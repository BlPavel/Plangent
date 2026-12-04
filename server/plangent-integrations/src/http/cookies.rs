//! `Set-Cookie` parsing and `Cookie` header assembly for form logins.
//!
//! Ported one-to-one from `receiveCookies` and `formStrategy.apply` in the
//! Node implementation (`server/infrastructure/http-client/*.ts`). The module
//! is pure: it never performs I/O and has no knowledge of sessions, storage or
//! authentication strategies.

use url::Url;

use crate::models::Cookie;

/// Epoch milliseconds of the current system time.
pub fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as f64)
        .unwrap_or(0.0)
}

/// Merges every `Set-Cookie` header of a response into `cookies`.
///
/// Cookies with a foreign `Domain`, an invalid name/value or an already
/// expired `Expires`/`Max-Age` are dropped. A new cookie replaces an existing
/// one with the same `(name, path)` pair, exactly like the Node implementation.
pub fn receive_cookies(
    cookies: &mut Vec<Cookie>,
    headers: &[(String, String)],
    url: &Url,
    now: f64,
) {
    for (_, line) in headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
    {
        let Some(cookie) = parse_cookie(line, url, now) else {
            continue;
        };
        cookies.retain(|existing| existing.name != cookie.name || existing.path != cookie.path);
        if cookie.expires.is_none_or(|expires| expires > now) {
            cookies.push(cookie);
        }
    }
}

/// Builds the `Cookie` request header for `url`, filtering by path, `Secure`
/// and expiration. Returns `None` when no cookie applies.
pub fn cookie_header(cookies: &[Cookie], url: &Url, now: f64) -> Option<String> {
    let path = url.path();
    let secure = url.scheme() == "https";
    let mut pairs: Vec<String> = Vec::new();
    for cookie in cookies {
        if cookie.secure && !secure {
            continue;
        }
        if cookie.expires.is_some_and(|expires| expires <= now) {
            continue;
        }
        if !path_matches(path, &cookie.path) {
            continue;
        }
        pairs.push(format!("{}={}", cookie.name, cookie.value));
    }
    (!pairs.is_empty()).then(|| pairs.join("; "))
}

fn path_matches(path: &str, scope: &str) -> bool {
    if path == scope {
        return true;
    }
    if scope.ends_with('/') {
        path.starts_with(scope)
    } else {
        path.starts_with(&format!("{scope}/"))
    }
}

fn parse_cookie(line: &str, url: &Url, now: f64) -> Option<Cookie> {
    let mut parts = line.split(';');
    let pair = parts.next()?;
    let equals = pair.find('=')?;
    if equals == 0 {
        return None;
    }
    let name = pair[..equals].trim();
    let value = pair[equals + 1..].trim();
    if !is_cookie_name(name) || value.contains(['\r', '\n', ';']) {
        return None;
    }

    let mut cookie = Cookie {
        name: name.to_string(),
        value: value.to_string(),
        path: default_path(url.path()),
        secure: false,
        expires: None,
    };
    let mut valid = true;
    for part in parts {
        let trimmed = part.trim();
        let (key, attribute) = trimmed.split_once('=').unwrap_or((trimmed, ""));
        match key.to_ascii_lowercase().as_str() {
            "domain" => {
                let domain = attribute.strip_prefix('.').unwrap_or(attribute);
                if !domain.eq_ignore_ascii_case(url.host_str().unwrap_or_default()) {
                    valid = false;
                }
            }
            "path" => {
                if attribute.starts_with('/') {
                    cookie.path = attribute.to_string();
                }
            }
            "secure" => cookie.secure = true,
            "expires" => {
                if let Some(expires) = parse_http_date(attribute) {
                    cookie.expires = Some(expires);
                }
            }
            "max-age" => {
                if let Some(seconds) = parse_integer(attribute) {
                    cookie.expires = Some(now + seconds * 1000.0);
                }
            }
            _ => {}
        }
    }
    valid.then_some(cookie)
}

/// `url.pathname.slice(0, url.pathname.lastIndexOf('/') + 1) || '/'`.
fn default_path(path: &str) -> String {
    match path.rfind('/') {
        Some(index) => path[..=index].to_string(),
        None => "/".to_string(),
    }
}

/// RFC 7230 token characters (`/^[!#$%&'*+.^_`|~0-9a-z-]+$/i`).
fn is_cookie_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(
                    c,
                    '!' | '#'
                        | '$'
                        | '%'
                        | '&'
                        | '\''
                        | '*'
                        | '+'
                        | '.'
                        | '^'
                        | '_'
                        | '`'
                        | '|'
                        | '~'
                        | '-'
                )
        })
}

/// `/^-?\d+$/` followed by `Number(...)`.
fn parse_integer(value: &str) -> Option<f64> {
    let digits = value.strip_prefix('-').unwrap_or(value);
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    value.parse::<f64>().ok()
}

/// Parses the three HTTP date forms understood by `Date.parse` in practice:
/// IMF-fixdate, RFC 850 and asctime. Returns epoch milliseconds.
fn parse_http_date(value: &str) -> Option<f64> {
    let parts: Vec<&str> = value
        .split_whitespace()
        .map(|part| part.trim_end_matches(','))
        .filter(|part| !part.is_empty())
        .collect();
    let parts = drop_weekday(&parts);

    if let [day, month, year, time, ..] = parts {
        if let Some(month) = month_number(month) {
            return date_time_ms(day, month, year, time, false);
        }
    }
    if let [month, day, time, year, ..] = parts {
        if let Some(month) = month_number(month) {
            return date_time_ms(day, month, year, time, false);
        }
    }
    if let [date, time, ..] = parts {
        let mut fields = date.split('-');
        let (day, month, year) = (fields.next()?, fields.next()?, fields.next()?);
        return date_time_ms(day, month_number(month)?, year, time, true);
    }
    None
}

fn drop_weekday<'a>(parts: &'a [&'a str]) -> &'a [&'a str] {
    match parts.first() {
        Some(first)
            if parts.len() >= 4
                && first.chars().all(|c| c.is_ascii_alphabetic())
                && month_number(first).is_none() =>
        {
            &parts[1..]
        }
        _ => parts,
    }
}

fn date_time_ms(day: &str, month: i64, year: &str, time: &str, short_year: bool) -> Option<f64> {
    let day: i64 = day.parse().ok()?;
    let mut year: i64 = year.parse().ok()?;
    if short_year {
        year += if year >= 50 { 1900 } else { 2000 };
    }
    let (hour, minute, second) = parse_time(time)?;
    if !(1..=31).contains(&day)
        || !(1..=12).contains(&month)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let days = days_from_civil(year, month, day);
    let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second;
    Some(seconds as f64 * 1000.0)
}

fn parse_time(value: &str) -> Option<(i64, i64, i64)> {
    let mut fields = value.split(':');
    let hour = fields.next()?.parse().ok()?;
    let minute = fields.next()?.parse().ok()?;
    let second = fields.next()?.parse().ok()?;
    Some((hour, minute, second))
}

fn month_number(value: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let lower = value.to_ascii_lowercase();
    MONTHS
        .iter()
        .position(|month| *month == lower)
        .map(|index| index as i64 + 1)
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(value: &str) -> Url {
        Url::parse(value).expect("valid url")
    }

    fn header(name: &str, value: &str) -> (String, String) {
        (name.to_string(), value.to_string())
    }

    fn receive(headers: &[(String, String)], target: &str, now: f64) -> Vec<Cookie> {
        let mut cookies = Vec::new();
        receive_cookies(&mut cookies, headers, &url(target), now);
        cookies
    }

    // ---- parsing -----------------------------------------------------------

    #[test]
    fn parses_a_basic_set_cookie_with_attributes() {
        let cookies = receive(
            &[header(
                "Set-Cookie",
                "sid=abc123; Path=/app; Secure; HttpOnly; SameSite=Lax",
            )],
            "http://service/app/login",
            1_000.0,
        );
        assert_eq!(
            cookies,
            vec![Cookie {
                name: "sid".into(),
                value: "abc123".into(),
                path: "/app".into(),
                secure: true,
                expires: None,
            }]
        );
    }

    #[test]
    fn trims_name_and_value_and_keeps_equals_in_the_value() {
        let cookies = receive(
            &[header("Set-Cookie", " token = a=b c ; Path=/ ")],
            "http://service/login",
            1_000.0,
        );
        assert_eq!(cookies.len(), 1);
        assert_eq!(cookies[0].name, "token");
        assert_eq!(cookies[0].value, "a=b c");
        assert_eq!(cookies[0].path, "/");
    }

    #[test]
    fn default_path_follows_the_response_url() {
        for (target, path) in [
            ("http://service/app/login", "/app/"),
            ("http://service/login", "/"),
            ("http://service/", "/"),
            ("http://service/a/b/c", "/a/b/"),
        ] {
            let cookies = receive(&[header("Set-Cookie", "a=1")], target, 1_000.0);
            assert_eq!(cookies[0].path, path, "for {target}");
        }
    }

    #[test]
    fn rejects_cookies_without_a_valid_pair() {
        for line in [
            "",
            "no-equals",
            "=value",
            "na me=value",
            "name=va\nlue",
            "name=va\rlue",
        ] {
            let cookies = receive(&[header("Set-Cookie", line)], "http://service/", 1_000.0);
            assert!(cookies.is_empty(), "expected {line:?} to be rejected");
        }
    }

    #[test]
    fn accepts_token_characters_in_cookie_names() {
        let cookies = receive(
            &[header("Set-Cookie", "a!#$%&'*+-.^_`|~9=1")],
            "http://service/",
            1_000.0,
        );
        assert_eq!(cookies[0].name, "a!#$%&'*+-.^_`|~9");
    }

    #[test]
    fn ignores_unknown_and_malformed_attributes() {
        let cookies = receive(
            &[
                header("Set-Cookie", "a=1; Max-Age=abc; Expires=not-a-date"),
                header("Set-Cookie", "b=2; Path=relative; Secure=maybe"),
            ],
            "http://service/x/y",
            1_000.0,
        );
        assert_eq!(cookies[0].path, "/x/");
        assert!(cookies[0].expires.is_none());
        assert_eq!(cookies[1].path, "/x/");
        // A bare `Secure` attribute means true regardless of its text, as in
        // the Node implementation.
        assert!(cookies[1].secure);
    }

    // ---- domain ------------------------------------------------------------

    #[test]
    fn accepts_a_matching_domain_case_insensitively() {
        for domain in ["service", "SERVICE", ".service", ".Service"] {
            let cookies = receive(
                &[header("Set-Cookie", &format!("a=1; Domain={domain}"))],
                "http://service/app",
                1_000.0,
            );
            assert_eq!(cookies.len(), 1, "expected domain {domain} to match");
        }
    }

    #[test]
    fn rejects_a_foreign_domain() {
        for domain in ["other", ".other", "service.example", "sub.service"] {
            let cookies = receive(
                &[header("Set-Cookie", &format!("a=1; Domain={domain}"))],
                "http://service/app",
                1_000.0,
            );
            assert!(
                cookies.is_empty(),
                "expected domain {domain} to be rejected"
            );
        }
    }

    #[test]
    fn compares_the_domain_with_the_hostname_without_a_port() {
        let cookies = receive(
            &[header("Set-Cookie", "a=1; Domain=service")],
            "http://service:8080/app",
            1_000.0,
        );
        assert_eq!(cookies.len(), 1);
    }

    // ---- expiration ---------------------------------------------------------

    #[test]
    fn keeps_a_future_http_date_expiry() {
        let cookies = receive(
            &[header(
                "Set-Cookie",
                "a=1; Expires=Wed, 21 Oct 2099 07:28:00 GMT",
            )],
            "http://service/",
            1_000.0,
        );
        assert_eq!(cookies[0].expires, Some(4_096_250_880_000.0));
    }

    #[test]
    fn drops_a_past_http_date_expiry() {
        let cookies = receive(
            &[header(
                "Set-Cookie",
                "a=1; Expires=Thu, 01 Jan 1970 00:00:01 GMT",
            )],
            "http://service/",
            now_ms(),
        );
        assert!(cookies.is_empty());
    }

    #[test]
    fn parses_rfc850_and_asctime_expiry_dates() {
        let rfc850 = receive(
            &[header(
                "Set-Cookie",
                "a=1; Expires=Sunday, 06-Nov-94 08:49:37 GMT",
            )],
            "http://service/",
            0.0,
        );
        assert_eq!(rfc850[0].expires, Some(784_111_777_000.0));

        let asctime = receive(
            &[header(
                "Set-Cookie",
                "a=1; Expires=Sun Nov  6 08:49:37 1994",
            )],
            "http://service/",
            0.0,
        );
        assert_eq!(asctime[0].expires, Some(784_111_777_000.0));
    }

    #[test]
    fn max_age_overrides_expires_and_uses_the_current_clock() {
        let now = 1_000_000.0;
        let cookies = receive(
            &[header(
                "Set-Cookie",
                "a=1; Expires=Wed, 21 Oct 2099 07:28:00 GMT; Max-Age=60",
            )],
            "http://service/",
            now,
        );
        assert_eq!(cookies[0].expires, Some(now + 60_000.0));

        let expired = receive(
            &[header("Set-Cookie", "a=1; Max-Age=-1")],
            "http://service/",
            now,
        );
        assert!(expired.is_empty());

        let removed = receive(
            &[header("Set-Cookie", "a=1; Max-Age=0")],
            "http://service/",
            now,
        );
        assert!(removed.is_empty());
    }

    #[test]
    fn expiry_equal_to_now_is_dropped() {
        let now = 1_000_000.0;
        let cookies = receive(
            &[header(
                "Set-Cookie",
                "a=1; Expires=Thu, 01 Jan 1970 00:16:40 GMT",
            )],
            "http://service/",
            now,
        );
        assert!(cookies.is_empty());
    }

    // ---- replacement ---------------------------------------------------------

    #[test]
    fn replaces_a_cookie_with_the_same_name_and_path() {
        let mut cookies = Vec::new();
        let target = url("http://service/app/login");
        receive_cookies(
            &mut cookies,
            &[header("Set-Cookie", "sid=old; Path=/app")],
            &target,
            1_000.0,
        );
        receive_cookies(
            &mut cookies,
            &[header("Set-Cookie", "sid=new; Path=/app")],
            &target,
            1_000.0,
        );
        assert_eq!(cookies.len(), 1);
        assert_eq!(cookies[0].value, "new");
    }

    #[test]
    fn keeps_cookies_with_the_same_name_on_different_paths() {
        let mut cookies = Vec::new();
        let target = url("http://service/");
        receive_cookies(
            &mut cookies,
            &[header("Set-Cookie", "sid=a; Path=/")],
            &target,
            1_000.0,
        );
        receive_cookies(
            &mut cookies,
            &[header("Set-Cookie", "sid=b; Path=/app")],
            &target,
            1_000.0,
        );
        assert_eq!(cookies.len(), 2);
    }

    #[test]
    fn processes_every_set_cookie_header_and_ignores_other_headers() {
        let cookies = receive(
            &[
                header("Content-Type", "text/plain"),
                header("set-cookie", "a=1"),
                header("SET-COOKIE", "b=2"),
            ],
            "http://service/",
            1_000.0,
        );
        assert_eq!(cookies.len(), 2);
        assert_eq!(cookies[0].name, "a");
        assert_eq!(cookies[1].name, "b");
    }

    // ---- Cookie header -------------------------------------------------------

    fn cookie(name: &str, value: &str, path: &str, secure: bool, expires: Option<f64>) -> Cookie {
        Cookie {
            name: name.into(),
            value: value.into(),
            path: path.into(),
            secure,
            expires,
        }
    }

    #[test]
    fn builds_the_cookie_header_for_applicable_cookies() {
        let cookies = vec![
            cookie("a", "1", "/", false, None),
            cookie("b", "2", "/app", false, None),
        ];
        assert_eq!(
            cookie_header(&cookies, &url("http://service/app/user"), 1_000.0),
            Some("a=1; b=2".to_string())
        );
    }

    #[test]
    fn filters_by_path_boundary() {
        let cookies = vec![cookie("a", "1", "/app", false, None)];
        assert_eq!(
            cookie_header(&cookies, &url("http://service/app"), 1_000.0).as_deref(),
            Some("a=1")
        );
        assert_eq!(
            cookie_header(&cookies, &url("http://service/app/users"), 1_000.0).as_deref(),
            Some("a=1")
        );
        assert!(cookie_header(&cookies, &url("http://service/application"), 1_000.0).is_none());
        assert!(cookie_header(&cookies, &url("http://service/other"), 1_000.0).is_none());
    }

    #[test]
    fn filters_secure_cookies_on_plain_http() {
        let cookies = vec![cookie("a", "1", "/", true, None)];
        assert!(cookie_header(&cookies, &url("http://service/"), 1_000.0).is_none());
        assert_eq!(
            cookie_header(&cookies, &url("https://service/"), 1_000.0).as_deref(),
            Some("a=1")
        );
    }

    #[test]
    fn filters_expired_cookies() {
        let cookies = vec![
            cookie("a", "1", "/", false, Some(1_000.0)),
            cookie("b", "2", "/", false, Some(1_001.0)),
        ];
        assert_eq!(
            cookie_header(&cookies, &url("http://service/"), 1_000.0).as_deref(),
            Some("b=2")
        );
    }

    #[test]
    fn returns_none_without_applicable_cookies() {
        assert!(cookie_header(&[], &url("http://service/"), 1_000.0).is_none());
    }
}
