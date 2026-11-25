//! Administrator-rights check.
//!
//! The embedded manifest requests `requireAdministrator`, so in normal use the process is
//! already elevated before `main` runs. This check still earns its place: the manifest can
//! be stripped, the binary can be launched through a loader that ignores it, and the
//! library is also used by tests and tooling that run unelevated.

pub const ELEVATION_ERROR_TITLE: &str = "Admin Rights Required";

pub const ELEVATION_ERROR_TEXT: &str = concat!(
    "Administrator rights are required to create symbolic links.\n\n",
    "Please close this window, right-click the executable and select ",
    "'Run as administrator'."
);

#[cfg(windows)]
pub fn is_elevated() -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }

        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut returned = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast(),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        );

        CloseHandle(token);
        ok != 0 && elevation.TokenIsElevated != 0
    }
}

#[cfg(not(windows))]
pub fn is_elevated() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elevation_error_text_matches_admin_requirement() {
        assert!(ELEVATION_ERROR_TEXT.contains("Administrator rights are required"));
        assert!(ELEVATION_ERROR_TEXT.contains("Run as administrator"));
    }

    #[test]
    fn is_elevated_does_not_panic() {
        // Exercises the token query on whatever privilege level the test runner has.
        let _ = is_elevated();
    }
}
