//! Fetching web pages as Markdown, for the Web pane.
//!
//! Kognit has no browser engine and does not want one (they are larger than
//! all of Kognit). Instead a page is fetched with reqwest, already in the
//! build for the API, and its HTML is turned into Markdown with `htmd`, which
//! the pane shows with the same renderer as the chat. That reads documentation,
//! READMEs, articles and search results well; pages that are built by
//! JavaScript come out nearly empty, and the pane offers the system browser
//! for those.
//!
//! Two sites get special handling because they matter most to a Rust
//! developer and read badly as HTML: crates.io is built by JavaScript, so a
//! crate's page is made from its public API (the facts and the README), and
//! web searches use DuckDuckGo's plain-HTML page, whose results are picked
//! out into a tidy list.
//!
//! Nothing here touches egui, so the same code can serve an agent's
//! `fetch_url` tool later.

use std::rc::Rc;
use std::time::Duration;

use markup5ever_rcdom::{Node, NodeData};
use reqwest::Url;

/// Pages larger than this are cut (the rest is rarely worth reading here).
const MAX_BYTES: usize = 4 * 1024 * 1024;
/// Who is asking. crates.io asks API clients to say who they are and how to
/// reach the project; this names the project, not the user.
pub const USER_AGENT: &str = "Kognit/0.1 (+https://github.com/ronmurphy/Kognit)";

/// A page ready to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    /// Where it ended up, after redirects: relative links resolve from here.
    pub url: String,
    pub title: String,
    pub markdown: String,
    /// The page's search boxes (see `SearchForm`). The Markdown has no
    /// forms, so the pane draws these itself, above the page.
    pub forms: Vec<SearchForm>,
}

/// A form on a page that takes typed words and is sent in the address
/// (`method="get"`): a site's search box, mostly. Enough to search a site
/// from the pane without a browser engine. Forms that post, log in, or
/// need scripts are left to the browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchForm {
    /// Where the form goes, as an absolute URL.
    pub action: String,
    /// The name the typed words are sent under (`q`, mostly).
    pub field: String,
    /// What the box says while empty: the page's own hint, or "Search".
    pub hint: String,
    /// The form's hidden fields, sent along unchanged.
    pub hidden: Vec<(String, String)>,
}

/// How many search boxes of one page are shown.
const MAX_FORMS: usize = 3;

impl SearchForm {
    /// The site the form searches, for the button's tip.
    pub fn host(&self) -> String {
        Url::parse(&self.action)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
            .unwrap_or_default()
    }

    /// The address that sending the form with `words` leads to.
    pub fn url_for(&self, words: &str) -> String {
        // duckduckgo.com's own results page is built by scripts; the
        // plain-HTML one the address bar uses is not.
        let host_is_ddg = Url::parse(&self.action)
            .ok()
            .and_then(|u| u.host_str().map(|h| h.ends_with("duckduckgo.com")))
            .unwrap_or(false);
        if host_is_ddg && self.field == "q" {
            return search_url(words, Engine::Web);
        }
        let Ok(mut url) = Url::parse(&self.action) else {
            return self.action.clone();
        };
        // A form replaces whatever query its action had, as browsers do.
        url.set_query(None);
        {
            let mut q = url.query_pairs_mut();
            for (k, v) in &self.hidden {
                q.append_pair(k, v);
            }
            q.append_pair(&self.field, words);
        }
        url.to_string()
    }
}

/// The search boxes of an HTML page at `url`: every `get` form with a box
/// for words, the first few of them.
pub fn search_forms(url: &str, html: &str) -> Vec<SearchForm> {
    let converter = htmd::HtmlToMarkdown::builder().build();
    let Ok(tree) = converter.html_to_tree(html) else {
        return Vec::new();
    };
    let mut forms = Vec::new();
    find_all(&tree, &|n| is_element(n, "form"), &mut forms);
    let mut out: Vec<SearchForm> = Vec::new();
    for form in &forms {
        // No method means `get`.
        let method = attr(form, "method").unwrap_or_default().to_lowercase();
        if !(method.is_empty() || method == "get") {
            continue;
        }
        // No action means the page itself.
        let action = attr(form, "action").unwrap_or_default();
        let Some(action) = resolve(url, &action) else {
            continue;
        };
        let mut inputs = Vec::new();
        find_all(
            form,
            &|n| is_element(n, "input") || is_element(n, "textarea"),
            &mut inputs,
        );
        let mut field: Option<(String, String)> = None; // (name, hint)
        let mut hidden = Vec::new();
        let mut secret = false;
        for input in &inputs {
            let Some(name) = attr(input, "name").filter(|n| !n.is_empty()) else {
                continue;
            };
            let kind = if is_element(input, "textarea") {
                "text".to_owned()
            } else {
                attr(input, "type").unwrap_or_default().to_lowercase()
            };
            match kind.as_str() {
                "" | "text" | "search" => {
                    if field.is_none() {
                        let hint = attr(input, "placeholder")
                            .or_else(|| attr(input, "aria-label"))
                            .or_else(|| attr(input, "title"))
                            .map(|h| squash(&h))
                            .filter(|h| !h.is_empty())
                            .unwrap_or_else(|| "Search".to_owned());
                        field = Some((name, hint));
                    }
                }
                "hidden" => hidden.push((name, attr(input, "value").unwrap_or_default())),
                // A form with a password is a login, not a search.
                "password" => secret = true,
                _ => {}
            }
        }
        let Some((field, hint)) = field else {
            continue;
        };
        if secret {
            continue;
        }
        let found = SearchForm {
            action,
            field,
            hint,
            hidden,
        };
        // Sites repeat their search box (header and footer, say).
        if !out
            .iter()
            .any(|f| f.action == found.action && f.field == found.field)
        {
            out.push(found);
        }
        if out.len() == MAX_FORMS {
            break;
        }
    }
    out
}

/// Where a search goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Engine {
    #[default]
    Web,
    Crates,
}

impl Engine {
    pub fn label(self) -> &'static str {
        match self {
            Engine::Web => "Web",
            Engine::Crates => "Crates",
        }
    }
}

/// What the user typed in the address box, as a URL to fetch: a URL as it
/// is (with `https://` added when there is no scheme), anything else as a
/// search.
pub fn address_to_url(input: &str, engine: Engine) -> String {
    let input = input.trim();
    let looks_like_url = !input.contains(char::is_whitespace)
        && (input.contains("://") || input.contains('.') || input.starts_with("localhost"));
    if looks_like_url {
        if input.contains("://") {
            input.to_owned()
        } else {
            format!("https://{input}")
        }
    } else {
        search_url(input, engine)
    }
}

pub fn search_url(terms: &str, engine: Engine) -> String {
    let base = match engine {
        Engine::Web => "https://html.duckduckgo.com/html/",
        Engine::Crates => "https://crates.io/search",
    };
    // `parse_with_params` does the percent-encoding.
    Url::parse_with_params(base, &[("q", terms)])
        .map(|u| u.to_string())
        .unwrap_or_else(|_| base.to_owned())
}

/// A link on `base` as an absolute URL. `None` for links that are not
/// pages (`javascript:`, `mailto:`), which the pane leaves to the system.
pub fn resolve(base: &str, href: &str) -> Option<String> {
    let url = match Url::parse(base) {
        Ok(b) => b.join(href).ok()?,
        Err(_) => Url::parse(href).ok()?,
    };
    match url.scheme() {
        "http" | "https" => Some(unwrap_redirect(url).to_string()),
        _ => None,
    }
}

/// DuckDuckGo's result links go through its redirector
/// (`duckduckgo.com/l/?uddg=<the real URL>`); go straight there instead.
fn unwrap_redirect(url: Url) -> Url {
    if url
        .host_str()
        .is_some_and(|h| h.ends_with("duckduckgo.com"))
        && url.path() == "/l/"
    {
        if let Some((_, real)) = url.query_pairs().find(|(k, _)| k == "uddg") {
            if let Ok(real) = Url::parse(&real) {
                return real;
            }
        }
    }
    url
}

/// How pages are fetched: an HTTP client (a timeout, our name), and
/// whether every address must be on the public internet.
///
/// The user's pane may go anywhere, a local server included. An agent's
/// fetch may not: Kognit's own MCP server and inspector listen on this
/// computer, and a router or printer on the local network is no business
/// of a page an agent was told to read. So the agent's fetcher checks the
/// address, and follows redirects itself, checking each one, instead of
/// letting reqwest follow them unseen.
#[derive(Clone)]
pub struct Fetcher {
    client: reqwest::Client,
    public_only: bool,
}

/// Redirects followed before giving up.
const MAX_REDIRECTS: usize = 5;

impl Fetcher {
    pub fn for_user() -> Self {
        Fetcher {
            client: Self::builder().build().unwrap_or_default(),
            public_only: false,
        }
    }

    pub fn for_agent() -> Self {
        Fetcher {
            client: Self::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap_or_default(),
            public_only: true,
        }
    }

    fn builder() -> reqwest::ClientBuilder {
        reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(20))
    }
}

/// Fetch `url` and turn it into a page.
pub async fn fetch(f: &Fetcher, url: &str) -> Result<Page, String> {
    let parsed = Url::parse(url).map_err(|e| format!("Not a web address: {e}"))?;
    if let Some(page) = crates_io(f, &parsed).await {
        return page;
    }
    let (final_url, content_type, body) = get(f, url).await?;
    Ok(page_from(&final_url, &content_type, &body))
}

/// Refuse an address that is not on the public internet: not http(s), or a
/// name that resolves to this computer, the local network, or a link-local
/// address. Every address a name resolves to is checked.
pub async fn check_public(url: &Url) -> Result<(), String> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(format!("Only http and https addresses: {url}"));
    }
    let host = url.host_str().ok_or_else(|| format!("No host in {url}"))?;
    let port = url.port_or_known_default().unwrap_or(443);
    // `lookup_host` takes "host:port"; an IPv6 literal keeps its brackets.
    let addrs: Vec<std::net::IpAddr> =
        tokio::net::lookup_host((host.trim_matches(['[', ']']), port))
            .await
            .map_err(|e| format!("Could not look up {host}: {e}"))?
            .map(|a| a.ip())
            .collect();
    if addrs.is_empty() {
        return Err(format!("{host} has no address"));
    }
    match addrs.iter().find(|ip| !is_public(**ip)) {
        Some(ip) => Err(format!(
            "{host} is a local or private address ({ip}); agents may only read public sites"
        )),
        None => Ok(()),
    }
}

/// Is this an address on the public internet?
pub fn is_public(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_documentation()
                // 100.64.0.0/10, carrier-grade NAT (also Tailscale).
                || (a == 100 && (64..128).contains(&b))
                // 0.0.0.0/8, "this network".
                || a == 0)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public(IpAddr::V4(v4));
            }
            let first = v6.segments()[0];
            !(v6.is_loopback()
                || v6.is_unspecified()
                // fc00::/7, unique local; fe80::/10, link-local.
                || (first & 0xfe00) == 0xfc00
                || (first & 0xffc0) == 0xfe80)
        }
    }
}

/// GET with a size cap. Returns the final URL, the content type and the body.
async fn get(f: &Fetcher, url: &str) -> Result<(String, String, String), String> {
    let mut url = url.to_owned();
    let mut hops = 0;
    // For an agent, redirects are followed here, one checked hop at a time.
    let mut resp = loop {
        if f.public_only {
            let parsed = Url::parse(&url).map_err(|e| format!("Not a web address: {e}"))?;
            check_public(&parsed).await?;
        }
        let resp = f
            .client
            .get(&url)
            .send()
            .await
            .map_err(|e| format!("Could not fetch {url}: {e}"))?;
        let next = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|loc| Url::parse(&url).ok()?.join(loc).ok());
        match next {
            Some(next) if f.public_only && resp.status().is_redirection() => {
                hops += 1;
                if hops > MAX_REDIRECTS {
                    return Err(format!("Too many redirects from {url}"));
                }
                url = next.to_string();
            }
            _ => break resp,
        }
    };
    let status = resp.status();
    let final_url = resp.url().to_string();
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    // Read in chunks so a huge download stops at the cap.
    let mut body = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("Reading {url}: {e}"))?
    {
        body.extend_from_slice(&chunk);
        if body.len() > MAX_BYTES {
            body.truncate(MAX_BYTES);
            break;
        }
    }
    if !status.is_success() && body.is_empty() {
        return Err(format!("{url} answered {status}"));
    }
    Ok((
        final_url,
        content_type,
        String::from_utf8_lossy(&body).into_owned(),
    ))
}

/// Build the page for a body of any type.
pub fn page_from(url: &str, content_type: &str, body: &str) -> Page {
    let name = Url::parse(url)
        .ok()
        .and_then(|u| u.path_segments()?.next_back().map(str::to_owned))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| url.to_owned());
    let page = |title: String, markdown: String| Page {
        url: url.to_owned(),
        title,
        markdown,
        forms: Vec::new(),
    };
    if content_type.contains("html") || (content_type.is_empty() && body.contains("<html")) {
        if is_ddg_results(url) {
            if let Some(page) = ddg_results(url, body) {
                return page;
            }
        }
        let (title, markdown) = html_to_markdown(body);
        let title = if title.is_empty() { name } else { title };
        let mut page = page(title, markdown);
        page.forms = search_forms(url, body);
        return page;
    }
    if content_type.contains("markdown") || url.ends_with(".md") {
        return page(name, body.to_owned());
    }
    if content_type.contains("json") {
        let pretty = serde_json::from_str::<serde_json::Value>(body)
            .and_then(|v| serde_json::to_string_pretty(&v))
            .unwrap_or_else(|_| body.to_owned());
        return page(name, format!("```json\n{pretty}\n```"));
    }
    if content_type.starts_with("image/") {
        return page(name, format!("![{url}]({url})"));
    }
    if content_type.starts_with("text/") || content_type.is_empty() {
        return page(name, format!("```\n{body}\n```"));
    }
    page(
        name,
        format!(
            "This is a `{content_type}` file, which Kognit does not show. Open it in your browser."
        ),
    )
}

/// Tags left out of a page: scripts and styles never read as text; site
/// navigation, headers, footers and forms repeat on every page; pictures
/// are left out to keep the pane light (their alt text goes with them).
const SKIP: &[&str] = &[
    "script", "style", "noscript", "template", "svg", "canvas", "iframe", "nav", "header",
    "footer", "form", "button", "input", "select", "img", "picture", "video", "audio",
];

/// The page's title and its main content as Markdown. The main content is
/// the `<main>` element when there is one, else the first `<article>`, else
/// the whole `<body>`.
pub fn html_to_markdown(html: &str) -> (String, String) {
    let converter = htmd::HtmlToMarkdown::builder()
        .skip_tags(SKIP.to_vec())
        .build();
    let Ok(tree) = converter.html_to_tree(html) else {
        return (String::new(), String::new());
    };
    let title = find(&tree, &|n| is_element(n, "title"))
        .map(|t| text_of(&t))
        .unwrap_or_default();
    let main = find(&tree, &|n| is_element(n, "main"))
        .or_else(|| find(&tree, &|n| is_element(n, "article")));
    let markdown = match main {
        Some(node) => converter.tree_to_markdown(&node),
        None => converter.tree_to_markdown(&tree),
    };
    (
        title.split_whitespace().collect::<Vec<_>>().join(" "),
        markdown,
    )
}

/// Is this node the element `tag`?
fn is_element(node: &Node, tag: &str) -> bool {
    matches!(&node.data, NodeData::Element { name, .. } if &*name.local == tag)
}

/// The value of an element's attribute.
fn attr(node: &Node, key: &str) -> Option<String> {
    match &node.data {
        NodeData::Element { attrs, .. } => attrs
            .borrow()
            .iter()
            .find(|a| &*a.name.local == key)
            .map(|a| a.value.to_string()),
        _ => None,
    }
}

fn has_class(node: &Node, class: &str) -> bool {
    attr(node, "class").is_some_and(|c| c.split_whitespace().any(|c| c == class))
}

/// The first node, depth first, that `test` accepts.
fn find(node: &Rc<Node>, test: &dyn Fn(&Node) -> bool) -> Option<Rc<Node>> {
    if test(node) {
        return Some(node.clone());
    }
    for child in node.children.borrow().iter() {
        if let Some(hit) = find(child, test) {
            return Some(hit);
        }
    }
    None
}

/// Every node, depth first, that `test` accepts (not looking inside a hit).
fn find_all(node: &Rc<Node>, test: &dyn Fn(&Node) -> bool, out: &mut Vec<Rc<Node>>) {
    if test(node) {
        out.push(node.clone());
        return;
    }
    for child in node.children.borrow().iter() {
        find_all(child, test, out);
    }
}

/// All the text inside a node, joined.
fn text_of(node: &Node) -> String {
    let mut out = String::new();
    if let NodeData::Text { contents } = &node.data {
        out.push_str(&contents.borrow());
    }
    for child in node.children.borrow().iter() {
        out.push_str(&text_of(child));
    }
    out
}

fn is_ddg_results(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| {
        u.host_str().is_some_and(|h| h.ends_with("duckduckgo.com")) && u.path().starts_with("/html")
    })
}

/// DuckDuckGo's plain-HTML results as a numbered list: title (a link),
/// address, snippet. `None` when the page has no results in the expected
/// shape (a changed layout, or a "too many requests" page), so the caller
/// shows the page as it is.
fn ddg_results(url: &str, html: &str) -> Option<Page> {
    let converter = htmd::HtmlToMarkdown::builder().build();
    let tree = converter.html_to_tree(html).ok()?;
    let mut results = Vec::new();
    find_all(&tree, &|n| has_class(n, "result__body"), &mut results);
    if results.is_empty() {
        return None;
    }
    let query = Url::parse(url)
        .ok()
        .and_then(|u| {
            u.query_pairs()
                .find(|(k, _)| k == "q")
                .map(|(_, v)| v.into_owned())
        })
        .unwrap_or_default();
    let mut md = String::new();
    let mut n = 0;
    for r in &results {
        let Some(link) = find(r, &|n| has_class(n, "result__a")) else {
            continue;
        };
        let Some(href) = attr(&link, "href").and_then(|h| resolve(url, &h)) else {
            continue;
        };
        // Sponsored results go through an ad redirect; leave them out.
        if href.contains("duckduckgo.com/y.js") {
            continue;
        }
        n += 1;
        let title = squash(&text_of(&link));
        let snippet = find(r, &|n| has_class(n, "result__snippet"))
            .map(|s| squash(&text_of(&s)))
            .unwrap_or_default();
        let shown = Url::parse(&href)
            .map(|u| format!("{}{}", u.host_str().unwrap_or(""), u.path()))
            .unwrap_or_else(|_| href.clone());
        md.push_str(&format!(
            "{n}. [{}](<{href}>)  \n   `{}`  \n   {}\n\n",
            escape_brackets(&title),
            shown.trim_end_matches('/'),
            snippet
        ));
    }
    Some(Page {
        url: url.to_owned(),
        title: format!("Search: {query}"),
        markdown: md,
        forms: Vec::new(),
    })
}

fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Square brackets would end a Markdown link's text early.
fn escape_brackets(s: &str) -> String {
    s.replace('[', "\\[").replace(']', "\\]")
}

/// crates.io pages are built by JavaScript, so their HTML is empty. Its
/// public API has the same facts: a crate (`/crates/<name>[/<version>]`)
/// and a search (`/search?q=`). `None` for any other address.
async fn crates_io(f: &Fetcher, url: &Url) -> Option<Result<Page, String>> {
    if url.host_str() != Some("crates.io") {
        return None;
    }
    let segs: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match segs.as_slice() {
        ["crates", name, rest @ ..] => {
            Some(crate_page(f, url.as_str(), name, rest.first().copied()).await)
        }
        ["search"] => {
            let q = url.query_pairs().find(|(k, _)| k == "q")?.1.into_owned();
            Some(crate_search(f, url.as_str(), &q).await)
        }
        _ => None,
    }
}

async fn api_json(f: &Fetcher, api: &str) -> Result<serde_json::Value, String> {
    let (_, _, body) = get(f, api).await?;
    serde_json::from_str(&body).map_err(|e| format!("crates.io answered oddly: {e}"))
}

async fn crate_page(
    f: &Fetcher,
    url: &str,
    name: &str,
    version: Option<&str>,
) -> Result<Page, String> {
    let api = format!("https://crates.io/api/v1/crates/{name}");
    let json = api_json(f, &api).await?;
    if let Some(err) = json["errors"][0]["detail"].as_str() {
        return Err(format!("crates.io: {err}"));
    }
    let c = &json["crate"];
    let s = |v: &serde_json::Value| v.as_str().unwrap_or("").to_owned();
    let version = version
        .map(str::to_owned)
        .or_else(|| c["max_stable_version"].as_str().map(str::to_owned))
        .unwrap_or_else(|| s(&c["max_version"]));
    let mut md = format!("# {name} {version}\n\n");
    if let Some(d) = c["description"].as_str() {
        md.push_str(&format!("{}\n\n", d.trim()));
    }
    md.push_str(&format!("```toml\n{name} = \"{version}\"\n```\n\n"));
    let mut links = vec![format!("[docs.rs](https://docs.rs/{name}/{version})")];
    for (label, key) in [("Repository", "repository"), ("Homepage", "homepage")] {
        if let Some(u) = c[key].as_str().filter(|u| !u.is_empty()) {
            links.push(format!("[{label}](<{u}>)"));
        }
    }
    md.push_str(&links.join(" · "));
    md.push_str("\n\n");
    let downloads = c["downloads"].as_u64().unwrap_or(0);
    let recent = c["recent_downloads"].as_u64().unwrap_or(0);
    let updated = s(&c["updated_at"]);
    md.push_str(&format!(
        "{} downloads ({} in the last 90 days) · updated {}\n\n",
        thousands(downloads),
        thousands(recent),
        updated.get(..10).unwrap_or(&updated)
    ));
    // Recent versions, newest first, as links to their own pages.
    if let Some(versions) = json["versions"].as_array() {
        let list: Vec<String> = versions
            .iter()
            .take(8)
            .filter_map(|v| v["num"].as_str())
            .map(|n| format!("[{n}](https://crates.io/crates/{name}/{n})"))
            .collect();
        if !list.is_empty() {
            md.push_str(&format!("Versions: {}\n\n", list.join(", ")));
        }
    }
    md.push_str("---\n\n");
    // The README, as crates.io stores it (rendered HTML).
    let readme = format!("https://crates.io/api/v1/crates/{name}/{version}/readme");
    match get(f, &readme).await {
        Ok((_, _, html)) if !html.trim().is_empty() => {
            let (_, readme_md) = html_to_markdown(&html);
            md.push_str(&readme_md);
        }
        _ => md.push_str("_No README on crates.io._"),
    }
    Ok(Page {
        url: url.to_owned(),
        title: format!("{name} {version} - crates.io"),
        markdown: md,
        forms: Vec::new(),
    })
}

async fn crate_search(f: &Fetcher, url: &str, q: &str) -> Result<Page, String> {
    let api = Url::parse_with_params(
        "https://crates.io/api/v1/crates",
        &[("q", q), ("per_page", "25")],
    )
    .map_err(|e| e.to_string())?;
    let json = api_json(f, api.as_str()).await?;
    let mut md = String::new();
    for (i, c) in json["crates"].as_array().into_iter().flatten().enumerate() {
        let name = c["name"].as_str().unwrap_or("");
        let version = c["max_stable_version"]
            .as_str()
            .or_else(|| c["max_version"].as_str())
            .unwrap_or("");
        let desc = c["description"].as_str().map(squash).unwrap_or_default();
        let downloads = thousands(c["downloads"].as_u64().unwrap_or(0));
        md.push_str(&format!(
            "{}. [{name}](https://crates.io/crates/{name}) `{version}` · {downloads} downloads  \n   {desc}\n\n",
            i + 1
        ));
    }
    if md.is_empty() {
        md = format!("No crates match \"{q}\".");
    }
    Ok(Page {
        url: url.to_owned(),
        title: format!("Crates: {q}"),
        markdown: md,
        forms: Vec::new(),
    })
}

/// 1234567 as "1,234,567".
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_and_searches() {
        assert_eq!(
            address_to_url("docs.rs/egui", Engine::Web),
            "https://docs.rs/egui"
        );
        assert_eq!(
            address_to_url("http://localhost:8080/x", Engine::Web),
            "http://localhost:8080/x"
        );
        assert_eq!(
            address_to_url("egui text edit", Engine::Web),
            "https://html.duckduckgo.com/html/?q=egui+text+edit"
        );
        assert_eq!(
            address_to_url("serde json", Engine::Crates),
            "https://crates.io/search?q=serde+json"
        );
    }

    #[test]
    fn links_resolve_and_skip_the_search_redirect() {
        let base = "https://docs.rs/egui/latest/egui/index.html";
        assert_eq!(
            resolve(base, "struct.Ui.html").as_deref(),
            Some("https://docs.rs/egui/latest/egui/struct.Ui.html")
        );
        assert_eq!(
            resolve(base, "/serde").as_deref(),
            Some("https://docs.rs/serde")
        );
        assert_eq!(resolve(base, "mailto:a@b.c"), None);
        assert_eq!(
            resolve(
                "https://html.duckduckgo.com/html/?q=x",
                "//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com%2Fa&rut=1"
            )
            .as_deref(),
            Some("https://example.com/a")
        );
    }

    #[test]
    fn search_boxes_are_found_and_sent_in_the_address() {
        let html = "<html><body>\
            <header><form action='/search' role='search'>\
              <input type='hidden' name='lang' value='en'>\
              <input type='search' name='q' placeholder=' Search  the docs '>\
              <button>Go</button></form></header>\
            <form action='/search'><input name='q'></form>\
            <form method='post' action='/comment'><input name='text'></form>\
            <form action='/login'><input name='user'><input type='password' name='p'></form>\
            <form action='/vote'><input type='checkbox' name='yes'></form>\
            <form><textarea name='words' aria-label='Ask'></textarea></form>\
            </body></html>";
        let forms = search_forms("https://example.org/docs/page?x=1", html);
        // The repeat, the post, the login and the checkbox are left out.
        assert_eq!(forms.len(), 2, "{forms:?}");
        assert_eq!(forms[0].hint, "Search the docs");
        assert_eq!(
            forms[0].url_for("two words"),
            "https://example.org/search?lang=en&q=two+words"
        );
        // No action: the page itself, with its old query replaced.
        assert_eq!(forms[1].hint, "Ask");
        assert_eq!(
            forms[1].url_for("hi"),
            "https://example.org/docs/page?words=hi"
        );
        // The page keeps its forms; other kinds of page have none.
        let page = page_from("https://example.org/", "text/html", html);
        assert_eq!(page.forms.len(), 2);
        assert!(page_from("https://example.org/a.txt", "text/plain", "x")
            .forms
            .is_empty());
        // DuckDuckGo's own box goes to the plain-HTML results.
        let ddg = search_forms(
            "https://duckduckgo.com/",
            "<form action='/'><input name='q' type='text'></form>",
        );
        assert_eq!(ddg[0].url_for("rust"), search_url("rust", Engine::Web));
    }

    #[test]
    fn the_main_part_of_a_page_becomes_markdown() {
        let html = "<html><head><title> The  Title </title><script>x()</script></head>\
                    <body><nav><a href='/'>Home</a></nav>\
                    <main><h1>Hello</h1><p>Some <a href='/a'>link</a>.</p>\
                    <img src='x.png' alt='pic'></main>\
                    <footer>footer text</footer></body></html>";
        let (title, md) = html_to_markdown(html);
        assert_eq!(title, "The Title");
        assert!(md.starts_with("# Hello"), "{md}");
        assert!(md.contains("[link](/a)"), "{md}");
        assert!(!md.contains("Home") && !md.contains("footer"), "{md}");
        assert!(!md.contains("x.png"), "{md}");
    }

    #[test]
    fn search_results_are_picked_out() {
        let html = r#"<html><body><form>search box</form>
            <div class="result results_links web-result"><div class="links_main links_deep result__body">
              <h2 class="result__title"><a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fdocs.rs%2Fegui&amp;rut=abc">egui - <b>Rust</b></a></h2>
              <a class="result__snippet" href="x">An easy-to-use immediate mode GUI.</a>
            </div></div>
            <div class="result result--ad"><div class="result__body">
              <a class="result__a" href="https://duckduckgo.com/y.js?ad=1">An advert</a>
            </div></div>
            </body></html>"#;
        let page = page_from(
            "https://html.duckduckgo.com/html/?q=egui",
            "text/html",
            html,
        );
        assert_eq!(page.title, "Search: egui");
        assert!(
            page.markdown
                .contains("1. [egui - Rust](<https://docs.rs/egui>)"),
            "{}",
            page.markdown
        );
        assert!(page.markdown.contains("An easy-to-use immediate mode GUI."));
        assert!(!page.markdown.contains("advert"), "{}", page.markdown);
        assert!(!page.markdown.contains("search box"));
    }

    #[test]
    fn local_and_private_addresses_are_not_public() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "192.168.0.1",
            "172.16.5.4",
            "169.254.1.1",
            "100.100.1.1",
            "0.0.0.0",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:127.0.0.1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["1.1.1.1", "151.101.1.1", "2606:4700::1111"] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[tokio::test]
    async fn the_agent_fetcher_refuses_this_computer() {
        let f = Fetcher::for_agent();
        let err = fetch(&f, "http://127.0.0.1:5719/").await.unwrap_err();
        assert!(err.contains("local or private"), "{err}");
        let err = fetch(&f, "http://localhost:8080/").await.unwrap_err();
        assert!(err.contains("local or private"), "{err}");
        let err = fetch(&f, "file:///etc/passwd").await.unwrap_err();
        assert!(err.contains("Only http"), "{err}");
    }

    /// Needs the network: `cargo test -- --ignored live_`.
    #[tokio::test]
    #[ignore]
    async fn live_the_agent_fetcher_follows_checked_redirects() {
        let f = Fetcher::for_agent();
        let page = fetch(&f, "https://docs.rs/htmd").await.unwrap();
        assert!(page.url.contains("/htmd/"), "{}", page.url);
        assert!(page.markdown.contains("Markdown"), "{}", page.markdown);
        let page = fetch(&f, &search_url("htmd", Engine::Crates))
            .await
            .unwrap();
        assert!(page.markdown.contains("[htmd]"), "{}", page.markdown);
    }

    #[test]
    fn other_content_types() {
        let p = page_from("https://x.org/a.json", "application/json", "{\"a\":1}");
        assert!(
            p.markdown.starts_with("```json\n{\n  \"a\": 1\n}"),
            "{}",
            p.markdown
        );
        let p = page_from("https://x.org/README.md", "text/plain", "# Hi");
        assert_eq!(p.markdown, "# Hi");
        let p = page_from("https://x.org/a.zip", "application/zip", "PK");
        assert!(p.markdown.contains("does not show"));
        assert_eq!(thousands(1234567), "1,234,567");
        assert_eq!(thousands(12), "12");
    }
}
