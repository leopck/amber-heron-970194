//! What a click on a link in an answer may do. Only web addresses (http and https) are opened, in the browser; files
//! on the server (project files, `/api/...` downloads) are fetched by the signed-in client; every other scheme
//! (`file:`, `javascript:`, custom app schemes) is refused, so an answer cannot make the operating system run or open
//! anything else. Relative links are resolved the way the website resolves them (web/src/components/Markdown.jsx).

use url::Url;

/// Where a link leads, once checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkTarget {
    /// A web page, opened in the browser.
    Web(Url),
    /// A file on the server, downloaded with the login: `path` is the server path with its query.
    Download { path: String, name: String },
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LinkRefused {
    #[error("{0}: links are not opened")]
    Scheme(String),
    #[error("a link within the answer")]
    Fragment,
    #[error("not a valid address")]
    Invalid,
}

/// What relative links are resolved against.
#[derive(Clone, Copy, Debug)]
pub struct LinkBase<'a> {
    pub server: &'a Url,
    /// The conversation's project: relative links name files in its workspace.
    pub project: Option<&'a str>,
}

const API_PREFIX: &str = "/api/";

impl LinkTarget {
    /// What the reader sees on hover: the real destination.
    pub fn describe(&self, server: &Url) -> String {
        match self {
            LinkTarget::Web(url) => url.to_string(),
            LinkTarget::Download { name, .. } => format!("Download {name} from {}", server.host_str().unwrap_or("the server")),
        }
    }
}

/// Checks `href` from an answer and says where it leads.
pub fn resolve(href: &str, base: LinkBase) -> Result<LinkTarget, LinkRefused> {
    let href = href.trim();
    if href.is_empty() {
        return Err(LinkRefused::Invalid);
    }
    if href.starts_with('#') {
        return Err(LinkRefused::Fragment);
    }
    match Url::parse(href) {
        Ok(url) => absolute(url, base),
        Err(url::ParseError::RelativeUrlWithoutBase) if href.starts_with('/') => {
            let url = base.server.join(href).map_err(|_| LinkRefused::Invalid)?;
            match workspace_path(url.path(), base.project) {
                Some(file) => project_file(&file, base.project),
                None => absolute(url, base),
            }
        }
        Err(url::ParseError::RelativeUrlWithoutBase) => project_file(href, base.project),
        Err(_) => Err(LinkRefused::Invalid),
    }
}

/// Where a picture in an answer is fetched from: a web address (http or https), or a path on the server (project
/// files through the file endpoint's preview). `None` for anything else, which is not fetched.
pub fn image_source(src: &str, base: LinkBase) -> Option<String> {
    let src = src.trim();
    match Url::parse(src) {
        Ok(url) => matches!(url.scheme(), "http" | "https").then(|| url.to_string()),
        Err(url::ParseError::RelativeUrlWithoutBase) if src.starts_with('/') => {
            let path = src.split(['?', '#']).next().unwrap_or_default();
            match workspace_path(path, base.project) {
                Some(file) => project_preview(&file, base.project?),
                None => Some(src.to_owned()),
            }
        }
        Err(url::ParseError::RelativeUrlWithoutBase) => {
            let file = percent_decode(src.split(['?', '#']).next().unwrap_or_default())?;
            project_preview(file.trim_start_matches("./"), base.project?)
        }
        Err(_) => None,
    }
}

fn project_preview(file: &str, project: &str) -> Option<String> {
    if file.is_empty() {
        return None;
    }
    let query: String = url::form_urlencoded::Serializer::new(String::new()).append_pair("preview", "1").append_pair("path", file).finish();
    Some(format!("/api/projects/{project}/file?{query}"))
}

fn absolute(url: Url, base: LinkBase) -> Result<LinkTarget, LinkRefused> {
    match url.scheme() {
        "http" | "https" => {}
        other => return Err(LinkRefused::Scheme(format!("{other}:"))),
    }
    if url.origin() == base.server.origin() && url.path().starts_with(API_PREFIX) {
        let path = match url.query() {
            Some(query) => format!("{}?{query}", url.path()),
            None => url.path().to_owned(),
        };
        let name = last_segment(url.path());
        return Ok(LinkTarget::Download { path, name });
    }
    Ok(LinkTarget::Web(url))
}

/// The workspace path in a `/data/projects/<project>/workspace/<path>` link, as the server writes them.
fn workspace_path(path: &str, project: Option<&str>) -> Option<String> {
    let prefix = format!("/data/projects/{}/workspace/", project?);
    path.strip_prefix(&prefix).filter(|p| !p.is_empty()).map(str::to_owned)
}

/// A file in the project's workspace, downloaded through the server's file endpoint.
fn project_file(relative: &str, project: Option<&str>) -> Result<LinkTarget, LinkRefused> {
    let project = project.ok_or(LinkRefused::Invalid)?;
    let without_suffix = relative.split(['?', '#']).next().unwrap_or_default();
    let decoded = percent_decode(without_suffix).ok_or(LinkRefused::Invalid)?;
    let file = decoded.trim_start_matches("./");
    if file.is_empty() {
        return Err(LinkRefused::Invalid);
    }
    let query: String = url::form_urlencoded::Serializer::new(String::new()).append_pair("raw", "1").append_pair("path", file).finish();
    Ok(LinkTarget::Download { path: format!("/api/projects/{project}/file?{query}"), name: last_segment(file) })
}

fn last_segment(path: &str) -> String {
    path.rsplit('/').find(|s| !s.is_empty()).unwrap_or("download").to_owned()
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> Url {
        Url::parse("https://hub.example.test/").expect("valid")
    }

    fn check(href: &str) -> Result<LinkTarget, LinkRefused> {
        let server = server();
        resolve(href, LinkBase { server: &server, project: Some("p1") })
    }

    #[test]
    fn web_addresses_open_in_the_browser() {
        assert_eq!(check("https://example.org/a?b=1"), Ok(LinkTarget::Web(Url::parse("https://example.org/a?b=1").expect("valid"))));
        assert_eq!(check("HTTP://Example.org/"), Ok(LinkTarget::Web(Url::parse("http://example.org/").expect("valid"))));
    }

    #[test]
    fn other_schemes_are_refused_whatever_their_case_or_spacing() {
        for href in ["file:///etc/passwd", "FILE:///C:/Windows/System32", "javascript:alert(1)", "JaVaScRiPt:alert(1)", " java\tscript:alert(1)", "vscode://open?x", "ms-settings:display", "data:text/html,<b>x</b>", "c:\\Windows\\notepad.exe"] {
            assert!(matches!(check(href), Err(LinkRefused::Scheme(_))), "{href} must be refused, got {:?}", check(href));
        }
    }

    #[test]
    fn relative_links_are_project_files_downloaded_with_the_login() {
        assert_eq!(
            check("docs/plan%20v2.md"),
            Ok(LinkTarget::Download { path: "/api/projects/p1/file?raw=1&path=docs%2Fplan+v2.md".into(), name: "plan v2.md".into() })
        );
        assert_eq!(check("./out.csv"), Ok(LinkTarget::Download { path: "/api/projects/p1/file?raw=1&path=out.csv".into(), name: "out.csv".into() }));
    }

    #[test]
    fn workspace_addresses_become_project_files() {
        assert_eq!(
            check("/data/projects/p1/workspace/site/index.html"),
            Ok(LinkTarget::Download { path: "/api/projects/p1/file?raw=1&path=site%2Findex.html".into(), name: "index.html".into() })
        );
    }

    #[test]
    fn server_api_links_download_and_other_server_pages_open() {
        assert_eq!(
            check("/api/turns/t1/files.zip"),
            Ok(LinkTarget::Download { path: "/api/turns/t1/files.zip".into(), name: "files.zip".into() })
        );
        assert_eq!(
            check("https://hub.example.test/api/attachments/a1/download?x=1"),
            Ok(LinkTarget::Download { path: "/api/attachments/a1/download?x=1".into(), name: "download".into() })
        );
        assert_eq!(check("/p/p1"), Ok(LinkTarget::Web(Url::parse("https://hub.example.test/p/p1").expect("valid"))));
    }

    #[test]
    fn api_paths_on_other_hosts_are_just_web_pages() {
        assert_eq!(check("https://evil.example/api/x"), Ok(LinkTarget::Web(Url::parse("https://evil.example/api/x").expect("valid"))));
    }

    #[test]
    fn fragments_and_empty_links_open_nothing() {
        assert_eq!(check("#section"), Err(LinkRefused::Fragment));
        assert_eq!(check("  "), Err(LinkRefused::Invalid));
        assert_eq!(check("bad%zzname"), Err(LinkRefused::Invalid));
    }

    #[test]
    fn pictures_come_from_the_web_or_the_project_and_nowhere_else() {
        let server = server();
        let base = LinkBase { server: &server, project: Some("p1") };
        assert_eq!(image_source("https://example.org/a.png", base).as_deref(), Some("https://example.org/a.png"));
        assert_eq!(image_source("charts/a%20b.png", base).as_deref(), Some("/api/projects/p1/file?preview=1&path=charts%2Fa+b.png"));
        assert_eq!(image_source("/api/attachments/x/preview", base).as_deref(), Some("/api/attachments/x/preview"));
        assert_eq!(image_source("file:///etc/passwd", base), None);
        assert_eq!(image_source("data:image/png;base64,AAAA", base), None);
    }

    #[test]
    fn relative_links_without_a_project_are_refused() {
        let server = server();
        assert_eq!(resolve("notes.md", LinkBase { server: &server, project: None }), Err(LinkRefused::Invalid));
    }
}
