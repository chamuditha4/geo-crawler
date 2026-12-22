//! Which real browser does a request pretend to be? Python: `botasaurus_requests` `browser=` / `os=`.
//!
//! Python generated *random* headers and a random OS. Here the whole identity — TLS ClientHello, HTTP/2
//! settings, header set and order, `sec-ch-ua` — comes from one `wreq-util` profile of a real browser
//! version, so the pieces always agree (CLAUDE.md §7: "headers must match the browser, OS and version").

use wreq_util::{Emulation, Platform, Profile};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserKind {
    Chrome,
    Firefox,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Windows,
    Mac,
    Linux,
}

impl Os {
    pub(crate) fn platform(self) -> Platform {
        match self {
            Os::Windows => Platform::Windows,
            Os::Mac => Platform::MacOS,
            Os::Linux => Platform::Linux,
        }
    }

    /// Python: `os="windows" | "mac" | "linux"`.
    pub fn parse(s: &str) -> Option<Os> {
        match s.to_ascii_lowercase().as_str() {
            "windows" | "win" => Some(Os::Windows),
            "mac" | "macos" => Some(Os::Mac),
            "linux" | "lin" => Some(Os::Linux),
            _ => None,
        }
    }

    /// A plausible random OS (weighted like real desktop traffic: Windows 72 %, macOS 20 %, Linux 8 %).
    pub fn random() -> Os {
        use rand::Rng;
        match rand::rng().random_range(0..100) {
            0..=71 => Os::Windows,
            72..=91 => Os::Mac,
            _ => Os::Linux,
        }
    }

    /// The OS this machine runs (what a browser here would report).
    pub fn host() -> Os {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::Mac
        } else {
            Os::Linux
        }
    }
}

const CHROME: &[(u32, Profile)] = &[
    (100, Profile::Chrome100),
    (101, Profile::Chrome101),
    (104, Profile::Chrome104),
    (105, Profile::Chrome105),
    (106, Profile::Chrome106),
    (107, Profile::Chrome107),
    (108, Profile::Chrome108),
    (109, Profile::Chrome109),
    (110, Profile::Chrome110),
    (114, Profile::Chrome114),
    (116, Profile::Chrome116),
    (117, Profile::Chrome117),
    (118, Profile::Chrome118),
    (119, Profile::Chrome119),
    (120, Profile::Chrome120),
    (123, Profile::Chrome123),
    (124, Profile::Chrome124),
    (126, Profile::Chrome126),
    (127, Profile::Chrome127),
    (128, Profile::Chrome128),
    (129, Profile::Chrome129),
    (130, Profile::Chrome130),
    (131, Profile::Chrome131),
    (132, Profile::Chrome132),
    (133, Profile::Chrome133),
    (134, Profile::Chrome134),
    (135, Profile::Chrome135),
    (136, Profile::Chrome136),
    (137, Profile::Chrome137),
    (138, Profile::Chrome138),
    (139, Profile::Chrome139),
    (140, Profile::Chrome140),
    (141, Profile::Chrome141),
    (142, Profile::Chrome142),
    (143, Profile::Chrome143),
    (144, Profile::Chrome144),
    (145, Profile::Chrome145),
    (146, Profile::Chrome146),
    (147, Profile::Chrome147),
    (148, Profile::Chrome148),
    (149, Profile::Chrome149),
];

const FIREFOX: &[(u32, Profile)] = &[
    (109, Profile::Firefox109),
    (117, Profile::Firefox117),
    (128, Profile::Firefox128),
    (133, Profile::Firefox133),
    (135, Profile::Firefox135),
    (136, Profile::Firefox136),
    (139, Profile::Firefox139),
    (142, Profile::Firefox142),
    (143, Profile::Firefox143),
    (144, Profile::Firefox144),
    (145, Profile::Firefox145),
    (146, Profile::Firefox146),
    (147, Profile::Firefox147),
    (148, Profile::Firefox148),
    (149, Profile::Firefox149),
    (150, Profile::Firefox150),
    (151, Profile::Firefox151),
];

/// The profile for `kind`: the newest one not newer than `version` (or the newest of all when `None`).
/// Returns the profile and the major version it really is.
pub fn profile_for(kind: BrowserKind, version: Option<u32>) -> (Profile, u32) {
    let table = match kind {
        BrowserKind::Chrome => CHROME,
        BrowserKind::Firefox => FIREFOX,
    };
    let pick = match version {
        None => table.last(),
        Some(v) => table.iter().rev().find(|(m, _)| *m <= v).or(table.first()),
    }
    .expect("tables are non-empty");
    (pick.1, pick.0)
}

pub(crate) fn emulation(profile: Profile, os: Os) -> Emulation {
    Emulation::builder()
        .profile(profile)
        .platform(os.platform())
        .build()
}

/// Browser, major version and OS described by a user-agent string (`None` for unknown clients).
/// Used by the clearance handoff: the HTTP identity must follow the browser that earned the cookies.
pub fn parse_user_agent(ua: &str) -> Option<(BrowserKind, u32, Os)> {
    let os = if ua.contains("Windows NT") {
        Os::Windows
    } else if ua.contains("Macintosh") {
        Os::Mac
    } else if ua.contains("Linux") || ua.contains("X11") {
        Os::Linux
    } else {
        return None;
    };
    let major = |marker: &str| {
        ua.split(marker)
            .nth(1)?
            .split(['.', ' '])
            .next()?
            .parse::<u32>()
            .ok()
    };
    // Edge/Opera also say "Chrome/": only treat a pure Chrome UA as Chrome.
    if ua.contains("Firefox/") {
        return Some((BrowserKind::Firefox, major("Firefox/")?, os));
    }
    if ua.contains("Chrome/") && !ua.contains("Edg/") && !ua.contains("OPR/") {
        return Some((BrowserKind::Chrome, major("Chrome/")?, os));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_older_profile() {
        assert_eq!(profile_for(BrowserKind::Chrome, Some(132)).1, 132);
        assert_eq!(
            profile_for(BrowserKind::Chrome, Some(121)).1,
            120,
            "121 has no profile: use the newest older one"
        );
        assert_eq!(
            profile_for(BrowserKind::Chrome, Some(99)).1,
            100,
            "older than all: oldest"
        );
        assert_eq!(profile_for(BrowserKind::Chrome, Some(999)).1, 149);
        assert_eq!(profile_for(BrowserKind::Chrome, None).1, 149);
        assert_eq!(profile_for(BrowserKind::Firefox, Some(130)).1, 128);
        assert_eq!(profile_for(BrowserKind::Firefox, None).1, 151);
    }

    #[test]
    fn user_agent_parsing() {
        let c = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/132.0.0.0 Safari/537.36";
        assert_eq!(
            parse_user_agent(c),
            Some((BrowserKind::Chrome, 132, Os::Linux))
        );
        let w = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.6099.109 Safari/537.36";
        assert_eq!(
            parse_user_agent(w),
            Some((BrowserKind::Chrome, 120, Os::Windows))
        );
        let f =
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:121.0) Gecko/20100101 Firefox/121.0";
        assert_eq!(
            parse_user_agent(f),
            Some((BrowserKind::Firefox, 121, Os::Mac))
        );
        let e = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/130.0.0.0 Safari/537.36 Edg/130.0.0.0";
        assert_eq!(parse_user_agent(e), None, "Edge is not Chrome");
        assert_eq!(parse_user_agent("curl/8.0"), None);
    }

    #[test]
    fn os_parsing() {
        assert_eq!(Os::parse("Windows"), Some(Os::Windows));
        assert_eq!(Os::parse("mac"), Some(Os::Mac));
        assert_eq!(Os::parse("beos"), None);
    }
}
