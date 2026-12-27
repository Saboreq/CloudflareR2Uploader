//! Which proxy a connection has to use, by the same rules as in 1.x: the environment variables come first,
//! then the settings of Windows. Nothing here is logged, because an address may contain a password.

use std::{
    env,
    sync::{
        Mutex, MutexGuard, PoisonError,
        mpsc::{self, SendError},
    },
    thread,
    time::{Duration, Instant},
};

use url::{Host, Url};

use crate::imp;

/// What the user chose in the settings of Windows.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct Settings {
    /// "Automatically detect settings".
    pub detect: bool,
    /// The address of a setup script.
    pub script: Option<String>,
    pub manual: Servers,
}

/// Proxies as Windows writes them.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct Servers {
    /// Like "host:port" or "http=a:1;https=b:2". Empty means a direct connection.
    pub list: String,
    /// Hosts that need no proxy, like "*.example.com;<local>".
    pub bypass: String,
}

/// Returns the address of the proxy for `url`, or nothing for a direct connection. The settings are read each
/// time, so changes apply at once. This may wait for the network: never call it on the thread of the user
/// interface.
pub fn for_url(url: &Url) -> Option<String> {
    if is_this_pc(url) {
        return None;
    }
    if let Some(answer) = from_environment(url, |name| env::var(name).ok()) {
        return answer;
    }
    let settings = imp::proxy::settings();
    automatic(&settings, url)
        .unwrap_or(settings.manual)
        .for_url(url)
}

fn is_this_pc(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => name == "localhost" || name.ends_with(".localhost"),
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    }
}

/// Completes an address like "host:port". Returns nothing for kinds of proxies this app cannot use.
fn address(text: &str) -> Option<String> {
    let text = text.trim();
    let url = if text.contains("://") {
        Url::parse(text)
    } else {
        Url::parse(&format!("http://{text}"))
    };
    let url = url.ok()?;
    (matches!(url.scheme(), "http" | "https") && url.has_host()).then(|| url.to_string())
}

/// Returns nothing if no variable names a proxy. Otherwise the settings of Windows do not count, even if
/// the answer is a direct connection.
fn from_environment(url: &Url, get: impl Fn(&str) -> Option<String>) -> Option<Option<String>> {
    let read = |name: &str| get(name).or_else(|| get(&name.to_lowercase()));
    let proxy = |name| address(&read(name)?);
    let all = proxy("ALL_PROXY");
    let http = proxy("HTTP_PROXY").or_else(|| all.clone());
    let https = proxy("HTTPS_PROXY").or(all);
    if http.is_none() && https.is_none() {
        return None;
    }
    let exceptions = read("NO_PROXY").unwrap_or_default();
    let host = host(url);
    let is_exception = exceptions.split(',').any(|entry| {
        let entry = entry.trim().to_lowercase();
        let name = entry.trim_start_matches("*.").trim_start_matches('.');
        entry == "*"
            || !name.is_empty()
                && host
                    .strip_suffix(name)
                    .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
    });
    let proxy = if url.scheme() == "https" { https } else { http };
    Some(proxy.filter(|_| !is_exception))
}

/// In lower case, and without the brackets of an IPv6 address.
fn host(url: &Url) -> &str {
    url.host_str()
        .unwrap_or_default()
        .trim_matches(['[', ']'].as_slice())
}

fn entries(list: &str) -> impl Iterator<Item = &str> {
    list.split(|c: char| c == ';' || c.is_whitespace())
        .filter(|entry| !entry.is_empty())
}

impl Servers {
    fn for_url(&self, url: &Url) -> Option<String> {
        if entries(&self.bypass).any(|entry| is_bypassed(entry, url)) {
            return None;
        }
        let mut any = None;
        for entry in entries(&self.list) {
            match entry.split_once('=') {
                Some((kind, server)) if kind.eq_ignore_ascii_case(url.scheme()) => {
                    return address(server);
                }
                Some(_) => {}
                None => any = any.or(Some(entry)),
            }
        }
        address(any?)
    }
}

/// Whether an entry of the list of exceptions means this address.
fn is_bypassed(entry: &str, url: &Url) -> bool {
    let entry = entry.to_lowercase();
    let host = host(url);
    if entry == "<local>" {
        return !host.contains(['.', ':']);
    }
    let entry = entry
        .split_once("://")
        .map_or(entry.as_str(), |(_, rest)| rest);
    let (pattern, port) = match entry.rsplit_once(':') {
        // An IPv6 address without brackets has no port.
        Some((name, _)) if name.contains(':') && !name.ends_with(']') => (entry, None),
        Some((name, port)) => (name, Some(port)),
        None => (entry, None),
    };
    let is_port = port.is_none_or(|port| {
        let actual = url.port_or_known_default();
        port == "*" || port.parse().ok() == actual
    });
    is_port && matches(pattern.trim_matches(['[', ']'].as_slice()), host)
}

/// "*" stands for any text.
fn matches(pattern: &str, text: &str) -> bool {
    let mut parts = pattern.split('*');
    let start = parts.next().unwrap_or_default();
    let Some(mut rest) = text.strip_prefix(start) else {
        return false;
    };
    let Some(end) = parts.next_back() else {
        return rest.is_empty();
    };
    for part in parts {
        match rest.split_once(part) {
            Some((_, after)) => rest = after,
            None => return false,
        }
    }
    rest.ends_with(end)
}

/// Settings whose automatic part did not work lately.
static FAILED: Mutex<Option<(Settings, Instant)>> = Mutex::new(None);

fn failed() -> MutexGuard<'static, Option<(Settings, Instant)>> {
    FAILED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Asks Windows to detect the proxy or to run the setup script. Returns nothing if that is turned off or
/// does not work; the manual settings count then.
fn automatic(settings: &Settings, url: &Url) -> Option<Servers> {
    // Detection is on by default in Windows, but few networks answer. So it must not cost much time.
    let (limit, pause) = match (&settings.script, settings.detect) {
        (Some(_), _) => (Duration::from_secs(10), Duration::from_secs(15)),
        (None, true) => (Duration::from_secs(3), Duration::from_secs(120)),
        (None, false) => return None,
    };
    // Held during the search, so that requests at the same time wait for one search and share its failure.
    let mut last = failed();
    if let Some((which, time)) = &*last
        && which == settings
        && time.elapsed() < pause
    {
        return None;
    }
    let asked = settings.clone();
    // Scripts need no more than the host, and names of files are nobody's business.
    let address = format!("{}/", url.origin().ascii_serialization());
    let answer = within(
        limit,
        move || imp::proxy::automatic(&asked, &address),
        // Windows remembers what it found, so it is fast from now on.
        || *failed() = None,
    );
    *last = answer.is_none().then(|| (settings.clone(), Instant::now()));
    answer
}

/// Does work that cannot be stopped, but waits only until `limit`. `on_late` runs if it finds something
/// after that.
fn within<T: Send + 'static>(
    limit: Duration,
    work: impl FnOnce() -> Option<T> + Send + 'static,
    on_late: impl FnOnce() + Send + 'static,
) -> Option<T> {
    let (sender, receiver) = mpsc::channel();
    let thread = thread::Builder::new().spawn(move || {
        if let Err(SendError(Some(_))) = sender.send(work()) {
            on_late();
        }
    });
    thread.ok()?;
    receiver.recv_timeout(limit).ok()?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn servers(list: &str, bypass: &str) -> Servers {
        Servers {
            list: list.to_owned(),
            bypass: bypass.to_owned(),
        }
    }

    #[test]
    fn lists_of_proxies_are_understood() {
        let url = url("https://id.r2.cloudflarestorage.com/");
        for (list, expected) in [
            ("", None),
            ("proxy:8080", Some("http://proxy:8080/")),
            ("proxy", Some("http://proxy/")),
            ("http://proxy:8080", Some("http://proxy:8080/")),
            ("https://proxy:8443", Some("https://proxy:8443/")),
            ("http=a:1;https=b:2", Some("http://b:2/")),
            ("http=a:1 HTTPS=http://b:2", Some("http://b:2/")),
            ("other:3;https=b:2", Some("http://b:2/")),
            ("first:1;second:2", Some("http://first:1/")),
            ("http=a:1", None),
            ("socks=s:1080", None),
            ("socks5://s:1080", None),
            ("[2001:db8::1]:8080", Some("http://[2001:db8::1]:8080/")),
            ("proxy:notaport", None),
        ] {
            let found = servers(list, "").for_url(&url);
            assert_eq!(found.as_deref(), expected, "{list}");
        }
    }

    #[test]
    fn exceptions_are_respected() {
        for (bypass, address, expected) in [
            ("", "https://a.example.com/", false),
            ("a.example.com", "https://a.example.com/", true),
            ("A.Example.com", "https://a.example.com/", true),
            ("example.com", "https://a.example.com/", false),
            ("*.example.com", "https://a.example.com/", true),
            ("*.example.com", "https://a.example.com.test/", false),
            ("*example*", "https://a.example.com/", true),
            ("a.*.com", "https://a.example.com/", true),
            ("a.*.com", "https://b.example.com/", false),
            ("aa*aa", "https://aaa/", false),
            ("x;*.example.com", "https://a.example.com/", true),
            ("x *.example.com", "https://a.example.com/", true),
            ("https://a.example.com", "https://a.example.com/", true),
            ("a.example.com:443", "https://a.example.com/", true),
            ("a.example.com:8443", "https://a.example.com/", false),
            ("10.*", "https://10.1.2.3/", true),
            ("10.*", "https://110.1.2.3/", false),
            ("[2001:db8::1]", "https://[2001:db8::1]/", true),
            ("2001:db8::1", "https://[2001:db8::1]/", true),
            ("[2001:db8::1]:443", "https://[2001:db8::1]/", true),
            ("<local>", "https://server/", true),
            ("x;<LOCAL>", "https://server/", true),
            ("<local>", "https://a.example.com/", false),
            ("<local>", "https://[2001:db8::1]/", false),
            ("*", "https://a.example.com/", true),
        ] {
            let found = servers("proxy:1", bypass).for_url(&url(address));
            assert_eq!(found.is_none(), expected, "{bypass} {address}");
        }
    }

    #[test]
    fn variables_come_before_the_settings_of_windows() {
        let ask = |address: &str, variables: &[(&str, &str)]| {
            from_environment(&url(address), |name| {
                let found = variables.iter().find(|(known, _)| *known == name);
                found.map(|(_, value)| (*value).to_owned())
            })
        };
        let proxy = |text: &str| Some(Some(text.to_owned()));
        let r2 = "https://id.example.com/";
        assert_eq!(ask(r2, &[]), None);
        assert_eq!(ask(r2, &[("HTTPS_PROXY", "")]), None);
        assert_eq!(ask(r2, &[("NO_PROXY", "*")]), None);
        assert_eq!(ask(r2, &[("HTTPS_PROXY", "p:1")]), proxy("http://p:1/"));
        assert_eq!(ask(r2, &[("https_proxy", "p:1")]), proxy("http://p:1/"));
        assert_eq!(ask(r2, &[("ALL_PROXY", "p:1")]), proxy("http://p:1/"));
        // Only for addresses without encryption, so this one is reached directly.
        assert_eq!(ask(r2, &[("HTTP_PROXY", "p:1")]), Some(None));
        let with_password = [("HTTPS_PROXY", "http://name:secret@p:1")];
        assert_eq!(ask(r2, &with_password), proxy("http://name:secret@p:1/"));
        for (exceptions, is_direct) in [
            ("id.example.com", true),
            ("other, EXAMPLE.com", true),
            (".example.com", true),
            ("*.example.com", true),
            ("ample.com", false),
            ("*", true),
            (",", false),
        ] {
            let variables = [("HTTPS_PROXY", "p:1"), ("NO_PROXY", exceptions)];
            let answer = ask(r2, &variables).unwrap();
            assert_eq!(answer.is_none(), is_direct, "{exceptions}");
        }
    }

    #[test]
    fn this_pc_needs_no_proxy() {
        for address in [
            "http://127.0.0.1:9000/",
            "https://127.0.0.1/",
            "https://localhost/",
            "https://[::1]/",
        ] {
            assert!(is_this_pc(&url(address)), "{address}");
            assert_eq!(for_url(&url(address)), None);
        }
        assert!(!is_this_pc(&url("https://localhost.example.com/")));
    }

    #[test]
    fn a_slow_search_is_not_waited_for() {
        let second = Duration::from_secs(1);
        assert_eq!(within(60 * second, || Some(1), || ()), Some(1));
        assert_eq!(within(60 * second, || None::<i32>, || ()), None);
        let (go, wait) = mpsc::channel();
        let (late, was_late) = mpsc::channel();
        let slow = move || wait.recv().ok();
        let on_late = move || late.send(()).unwrap();
        assert_eq!(within(Duration::from_millis(20), slow, on_late), None);
        go.send(2).unwrap();
        was_late.recv_timeout(60 * second).unwrap();
    }
}
