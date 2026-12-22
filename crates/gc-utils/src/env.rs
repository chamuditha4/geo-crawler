//! Environment detection. Python: `botasaurus/env.py` and `IS_PRODUCTION` in `decorators_common.py`.

use std::sync::OnceLock;

fn is_docker_uncached() -> bool {
    if cfg!(windows) || cfg!(target_os = "macos") {
        return false;
    }
    std::path::Path::new("/.dockerenv").exists()
        || std::fs::read_to_string("/proc/self/cgroup")
            .map(|s| s.contains("docker"))
            .unwrap_or(false)
        || is_in_kubernetes()
}

/// Python: `IS_IN_KUBERNETES`
pub fn is_in_kubernetes() -> bool {
    std::env::var_os("KUBERNETES_SERVICE_HOST").is_some()
}

/// Python: `IS_DOCKER`
pub fn is_docker() -> bool {
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(is_docker_uncached)
}

/// Python: `IS_VM` (`VM=true`)
pub fn is_vm() -> bool {
    std::env::var("VM").map(|v| v == "true").unwrap_or(false)
}

/// Python: `IS_PRODUCTION` from `decorators_common.py`
/// (`IS_VM_OR_DOCKER or ENV == "production"`). Evaluated once per process.
pub fn is_production() -> bool {
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| {
        is_docker()
            || is_vm()
            || std::env::var("ENV")
                .map(|v| v == "production")
                .unwrap_or(false)
    })
}

/// Python: `is_vmish` in `botasaurus_driver/core/env.py` (docker, `VM=true` or Gitpod).
pub fn is_vmish() -> bool {
    is_docker() || is_vm() || std::env::var_os("GITPOD_WORKSPACE_ID").is_some()
}
