//! WebRTC IP-leak policy (CLAUDE.md §5.1).
//!
//! A browser behind a proxy still leaks its real address through WebRTC (STUN over UDP bypasses the
//! HTTP proxy). Chrome's `webrtc.ip_handling_policy = disable_non_proxied_udp` closes that hole while
//! WebRTC keeps working through the proxy. We set it both in the profile's `Preferences` (merged, never
//! clobbered) and with `--force-webrtc-ip-handling-policy`. We never pass
//! `--disable-features=WebRtcHideLocalIpsWithMdns`, so Chrome's mDNS obfuscation of LAN addresses stays on.

use gc_utils::{Error, Result};
use serde_json::{json, Map, Value};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WebRtcPolicy {
    /// Chrome default. Not allowed with a proxy — it is upgraded to `ProxyOnly`.
    Default,
    /// `disable_non_proxied_udp`: WebRTC only through the proxy, so the real IP never shows. **Default.**
    #[default]
    ProxyOnly,
    /// `default_public_interface_only`: hides LAN IPs but can still reveal the public IP. Use without a proxy.
    PublicOnly,
    /// `ProxyOnly` plus removal of `RTCPeerConnection` & co. Opt-in: a missing WebRTC API is itself a fingerprint.
    Disabled,
}

impl WebRtcPolicy {
    /// Apply the rules that depend on whether a proxy is in use. Returns the policy to use and a warning
    /// to log when it had to be changed.
    pub fn effective(self, has_proxy: bool) -> (WebRtcPolicy, Option<&'static str>) {
        match (self, has_proxy) {
            (WebRtcPolicy::Default, true) => (
                WebRtcPolicy::ProxyOnly,
                Some("webrtc=Default would leak the real IP behind a proxy; using ProxyOnly instead"),
            ),
            (WebRtcPolicy::PublicOnly, true) => (
                WebRtcPolicy::ProxyOnly,
                Some("webrtc=PublicOnly can still reveal the real public IP behind a proxy; using ProxyOnly instead"),
            ),
            (p, _) => (p, None),
        }
    }

    /// Chrome's `webrtc.ip_handling_policy` value (`None` = leave Chrome's default).
    pub fn ip_handling_policy(self) -> Option<&'static str> {
        match self {
            WebRtcPolicy::Default => None,
            WebRtcPolicy::ProxyOnly | WebRtcPolicy::Disabled => Some("disable_non_proxied_udp"),
            WebRtcPolicy::PublicOnly => Some("default_public_interface_only"),
        }
    }

    /// The command-line flag (`--force-webrtc-ip-handling-policy=...`).
    pub fn chrome_flag(self) -> Option<String> {
        self.ip_handling_policy()
            .map(|p| format!("--force-webrtc-ip-handling-policy={p}"))
    }

    /// Script for `Page.addScriptToEvaluateOnNewDocument` (only `Disabled`).
    pub fn disable_script(self) -> Option<&'static str> {
        (self == WebRtcPolicy::Disabled).then_some(
            "for (const k of ['RTCPeerConnection','webkitRTCPeerConnection','RTCDataChannel']) { try { delete window[k]; } catch (e) {} }",
        )
    }

    /// Merge the policy into `<profile_dir>/Default/Preferences` (created if missing).
    pub fn apply_to_profile(self, profile_dir: &Path) -> Result<()> {
        let Some(policy) = self.ip_handling_policy() else {
            return Ok(());
        };
        let dir = profile_dir.join("Default");
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("Preferences");
        let mut root: Value = match std::fs::read_to_string(&path) {
            Ok(t) if !t.trim().is_empty() => serde_json::from_str(&t).map_err(|e| {
                Error::Driver(format!(
                    "profile Preferences is not valid JSON ({}): {e}",
                    path.display()
                ))
            })?,
            _ => json!({}),
        };
        let obj = root
            .as_object_mut()
            .ok_or_else(|| Error::Driver("profile Preferences is not a JSON object".into()))?;
        let webrtc = obj
            .entry("webrtc")
            .or_insert_with(|| Value::Object(Map::new()));
        let w = webrtc
            .as_object_mut()
            .ok_or_else(|| Error::Driver("Preferences `webrtc` is not an object".into()))?;
        w.insert("ip_handling_policy".into(), json!(policy));
        w.insert("multiple_routes_enabled".into(), json!(false));
        if policy == "disable_non_proxied_udp" {
            w.insert("nonproxied_udp_enabled".into(), json!(false));
        }
        let tmp = dir.join("Preferences.gc-tmp");
        std::fs::write(&tmp, serde_json::to_vec(&root)?)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_proxy_only_and_default_with_proxy_is_upgraded() {
        assert_eq!(WebRtcPolicy::default(), WebRtcPolicy::ProxyOnly);
        let (p, w) = WebRtcPolicy::Default.effective(true);
        assert_eq!(p, WebRtcPolicy::ProxyOnly);
        assert!(w.unwrap().contains("leak"));
        assert_eq!(
            WebRtcPolicy::Default.effective(false),
            (WebRtcPolicy::Default, None)
        );
        assert_eq!(
            WebRtcPolicy::PublicOnly.effective(true).0,
            WebRtcPolicy::ProxyOnly
        );
        assert_eq!(
            WebRtcPolicy::PublicOnly.effective(false).0,
            WebRtcPolicy::PublicOnly
        );
        assert_eq!(
            WebRtcPolicy::Disabled.effective(true),
            (WebRtcPolicy::Disabled, None)
        );
    }

    #[test]
    fn flags_and_scripts() {
        assert_eq!(
            WebRtcPolicy::ProxyOnly.chrome_flag().unwrap(),
            "--force-webrtc-ip-handling-policy=disable_non_proxied_udp"
        );
        assert_eq!(
            WebRtcPolicy::PublicOnly.chrome_flag().unwrap(),
            "--force-webrtc-ip-handling-policy=default_public_interface_only"
        );
        assert!(WebRtcPolicy::Default.chrome_flag().is_none());
        assert!(WebRtcPolicy::ProxyOnly.disable_script().is_none());
        assert!(WebRtcPolicy::Disabled
            .disable_script()
            .unwrap()
            .contains("RTCPeerConnection"));
    }

    #[test]
    fn preferences_are_merged_not_clobbered() {
        let d = tempfile::tempdir().unwrap();
        let prefs = d.path().join("Default/Preferences");
        std::fs::create_dir_all(prefs.parent().unwrap()).unwrap();
        std::fs::write(
            &prefs,
            r#"{"browser":{"theme":"dark"},"webrtc":{"keep_me":1,"ip_handling_policy":"default"},"profile":{"name":"x"}}"#,
        )
        .unwrap();
        WebRtcPolicy::ProxyOnly.apply_to_profile(d.path()).unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&prefs).unwrap()).unwrap();
        assert_eq!(v["browser"]["theme"], "dark");
        assert_eq!(v["profile"]["name"], "x");
        assert_eq!(v["webrtc"]["keep_me"], 1);
        assert_eq!(v["webrtc"]["ip_handling_policy"], "disable_non_proxied_udp");
        assert_eq!(v["webrtc"]["multiple_routes_enabled"], false);
        assert_eq!(v["webrtc"]["nonproxied_udp_enabled"], false);
        assert!(!d.path().join("Default/Preferences.gc-tmp").exists());
    }

    #[test]
    fn creates_preferences_in_a_fresh_profile_and_rejects_corrupt_ones() {
        let d = tempfile::tempdir().unwrap();
        WebRtcPolicy::PublicOnly.apply_to_profile(d.path()).unwrap();
        let v: Value = serde_json::from_str(
            &std::fs::read_to_string(d.path().join("Default/Preferences")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            v["webrtc"]["ip_handling_policy"],
            "default_public_interface_only"
        );
        assert!(v["webrtc"].get("nonproxied_udp_enabled").is_none());
        // Default writes nothing
        let e = tempfile::tempdir().unwrap();
        WebRtcPolicy::Default.apply_to_profile(e.path()).unwrap();
        assert!(!e.path().join("Default").exists());
        // corrupt prefs are an error, not silently overwritten
        std::fs::write(d.path().join("Default/Preferences"), "{not json").unwrap();
        assert!(WebRtcPolicy::ProxyOnly.apply_to_profile(d.path()).is_err());
    }
}
