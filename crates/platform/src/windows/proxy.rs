//! The proxy settings of the Windows user.

use std::{ffi::c_void, ptr, sync::OnceLock};

use windows::{
    Win32::{
        Foundation::{GlobalFree, HGLOBAL},
        Networking::WinHttp::{
            ERROR_WINHTTP_LOGIN_FAILURE, WINHTTP_ACCESS_TYPE_NO_PROXY,
            WINHTTP_AUTO_DETECT_TYPE_DHCP, WINHTTP_AUTO_DETECT_TYPE_DNS_A,
            WINHTTP_AUTOPROXY_AUTO_DETECT, WINHTTP_AUTOPROXY_CONFIG_URL, WINHTTP_AUTOPROXY_OPTIONS,
            WINHTTP_CURRENT_USER_IE_PROXY_CONFIG, WINHTTP_PROXY_INFO,
            WinHttpGetIEProxyConfigForCurrentUser, WinHttpGetProxyForUrl, WinHttpOpen,
            WinHttpSetTimeouts,
        },
    },
    core::{HRESULT, HSTRING, PCWSTR, PWSTR},
};

use crate::proxy::{Servers, Settings};

/// For each step of loading a setup script, in milliseconds.
const TIMEOUT: i32 = 10_000;

/// Reads the settings without using the network.
pub fn settings() -> Settings {
    let mut config = WINHTTP_CURRENT_USER_IE_PROXY_CONFIG::default();
    // SAFETY: `config` outlives the call.
    if unsafe { WinHttpGetIEProxyConfigForCurrentUser(&mut config) }.is_err() {
        return Settings::default();
    }
    // SAFETY: the call succeeded, so each text is null or belongs to this function, which uses it once.
    let [script, list, bypass] = unsafe {
        [
            take(config.lpszAutoConfigUrl),
            take(config.lpszProxy),
            take(config.lpszProxyBypass),
        ]
    };
    Settings {
        detect: config.fAutoDetect.as_bool(),
        script: Some(script).filter(|script| !script.is_empty()),
        manual: Servers { list, bypass },
    }
}

/// Detects the proxy or runs the setup script, for one address. This can take many seconds.
pub fn automatic(settings: &Settings, url: &str) -> Option<Servers> {
    let session = session()?;
    let url = HSTRING::from(url);
    let script = settings.script.as_ref().map(HSTRING::from);
    let mut options = WINHTTP_AUTOPROXY_OPTIONS::default();
    if settings.detect {
        options.dwFlags |= WINHTTP_AUTOPROXY_AUTO_DETECT;
        options.dwAutoDetectFlags = WINHTTP_AUTO_DETECT_TYPE_DHCP | WINHTTP_AUTO_DETECT_TYPE_DNS_A;
    }
    if let Some(script) = &script {
        options.dwFlags |= WINHTTP_AUTOPROXY_CONFIG_URL;
        options.lpszAutoConfigUrl = PCWSTR(script.as_ptr());
    }
    let mut info = WINHTTP_PROXY_INFO::default();
    let mut ask = |options: &mut WINHTTP_AUTOPROXY_OPTIONS| {
        // SAFETY: the session is never closed, and everything else outlives the call.
        unsafe { WinHttpGetProxyForUrl(session, &url, options, &mut info) }
    };
    let mut result = ask(&mut options);
    let login = HRESULT::from_win32(ERROR_WINHTTP_LOGIN_FAILURE);
    if result.as_ref().is_err_and(|error| error.code() == login) {
        // The server of the script wants to know the Windows user. Windows advises to ask without first.
        options.fAutoLogonIfChallenged = true.into();
        result = ask(&mut options);
    }
    result.ok()?;
    // SAFETY: the call succeeded, so each text is null or belongs to this function, which uses it once.
    let (list, bypass) = unsafe { (take(info.lpszProxy), take(info.lpszProxyBypass)) };
    Some(if info.dwAccessType == WINHTTP_ACCESS_TYPE_NO_PROXY {
        Servers::default()
    } else {
        Servers { list, bypass }
    })
}

/// One for the whole program, because it remembers setup scripts.
fn session() -> Option<*mut c_void> {
    static SESSION: OnceLock<usize> = OnceLock::new();
    let session = *SESSION.get_or_init(|| {
        // SAFETY: no pointers are passed.
        let session = unsafe {
            WinHttpOpen(
                PCWSTR::null(),
                WINHTTP_ACCESS_TYPE_NO_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        };
        if !session.is_null() {
            // SAFETY: the session is open. Without this the limits of Windows apply, which are longer.
            let _ = unsafe { WinHttpSetTimeouts(session, TIMEOUT, TIMEOUT, TIMEOUT, TIMEOUT) };
        }
        session.expose_provenance()
    });
    let session = ptr::with_exposed_provenance_mut::<c_void>(session);
    (!session.is_null()).then_some(session)
}

/// Copies a text and frees it. Null becomes an empty text.
///
/// # Safety
/// `text` is null or a text from `GlobalAlloc` that nobody uses afterwards.
unsafe fn take(text: PWSTR) -> String {
    if text.is_null() {
        return String::new();
    }
    // SAFETY: the caller guarantees a valid text.
    let copy = String::from_utf16_lossy(unsafe { text.as_wide() });
    // SAFETY: the caller hands it over. Freeing can fail only for a wrong address.
    let _ = unsafe { GlobalFree(Some(HGLOBAL(text.0.cast()))) };
    copy
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    /// Whatever the settings of this PC are, asking must not fail or hang.
    #[test]
    fn the_settings_of_this_pc_can_be_read() {
        let _ = settings();
        let url = url::Url::parse("https://r2.example.test/").unwrap();
        let start = Instant::now();
        let _ = crate::proxy::for_url(&url);
        assert!(start.elapsed() < Duration::from_secs(15));
    }

    #[test]
    fn a_setup_script_that_does_not_exist_is_no_answer() {
        let settings = Settings {
            script: Some("http://127.0.0.1:9/proxy.pac".to_owned()),
            ..Settings::default()
        };
        assert!(automatic(&settings, "https://r2.example.test/").is_none());
    }
}
