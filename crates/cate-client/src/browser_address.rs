//! What the person typed into a browser's address field, for every shell.

pub fn web_url(uri: &str) -> Option<url::Url> {
    if uri.len() > cate_model::MAX_BROWSER_URL_BYTES {
        return None;
    }
    let (_, rest) = uri.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty()
        || authority.contains('@')
        || uri
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace() || ch == '\\')
    {
        return None;
    }
    let url = url::Url::parse(uri).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.as_str().len() <= cate_model::MAX_BROWSER_URL_BYTES)
        .then_some(url)
}

/// The search page of the workspace's engine.
pub fn search_url(engine: &str, query: &str) -> Option<url::Url> {
    let page = match engine {
        "duckDuckGo" => "https://duckduckgo.com/",
        "bing" => "https://www.bing.com/search",
        "brave" => "https://search.brave.com/search",
        _ => "https://www.google.com/search",
    };
    let mut url = url::Url::parse(page).ok()?;
    url.query_pairs_mut().append_pair("q", query);
    web_url(url.as_str())
}

/// The absolute path of the computer's file that was typed, as a path or a
/// `file:` address.
pub fn typed_path(input: &str) -> Option<String> {
    let input = input.trim();
    if input.starts_with('/') {
        return Some(input.to_owned());
    }
    let url = url::Url::parse(input).ok()?;
    let path = url.to_file_path().ok()?;
    (url.scheme() == "file").then(|| path.to_str().map(str::to_owned))?
}

/// The web page for what the person typed: an address or a search. None for
/// an address that is not a web page or does not work.
pub fn typed_address(input: &str, engine: &str) -> Option<url::Url> {
    let input = input.trim();
    if input.is_empty() || input.len() > cate_model::MAX_BROWSER_URL_BYTES {
        return None;
    }
    if let Some(url) = web_url(input) {
        return Some(url);
    }
    let scheme = input.split_once(':').is_some_and(|(scheme, rest)| {
        (rest.starts_with("//") || matches!(scheme, "about" | "data" | "file" | "javascript"))
            && scheme.starts_with(|first: char| first.is_ascii_alphabetic())
            && scheme
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"+-.".contains(&byte))
    });
    let drive = matches!(input.as_bytes(), [letter, b':', b'\\' | b'/', ..] if letter.is_ascii_alphabetic());
    if scheme || drive || input.starts_with('/') {
        return None;
    }
    if input.contains(char::is_whitespace) {
        return search_url(engine, input);
    }

    let authority = input.split(['/', '?', '#']).next()?;
    let host = if authority.starts_with("[::1]") {
        "[::1]"
    } else {
        authority.split(':').next()?
    };
    let port = authority[host.len()..].strip_prefix(':');
    let numbered = port.is_some_and(|digits| {
        !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
    });
    let scheme = if host.eq_ignore_ascii_case("localhost") || matches!(host, "127.0.0.1" | "[::1]")
    {
        "http"
    } else if input.contains('.') || numbered {
        "https"
    } else {
        return search_url(engine, input);
    };
    if port.is_some() && !numbered {
        return None;
    }
    web_url(&format!("{scheme}://{input}"))
}
