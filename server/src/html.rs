//! The few HTML helpers the login pages and the admin backend share.
//!
//! Server-rendered, no build step: a page is a `format!` with an embedded
//! style block. Every value that does not come from this file goes through
//! [`escape`] — file names, GitHub logins, form input, labels.

/// Escapes the five characters that matter in text and in attribute values.
pub fn escape(value: &str) -> String {
  let mut out = String::with_capacity(value.len() + 8);
  for character in value.chars() {
    match character {
      '&' => out.push_str("&amp;"),
      '<' => out.push_str("&lt;"),
      '>' => out.push_str("&gt;"),
      '"' => out.push_str("&quot;"),
      '\'' => out.push_str("&#39;"),
      _ => out.push(character),
    }
  }
  out
}

/// One entry of the top navigation: key for the active state, target, label.
pub type NavItem = (&'static str, &'static str, &'static str);

/// The second level below the header: the tabs of an area ("Messungen" has
/// "Einladungen" and "Ergebnisse").
pub struct SubNav<'a> {
  pub items: &'a [NavItem],
  pub active: &'a str,
}

const STYLE: &str = r#"
:root{color-scheme:dark;--bg:#0e1116;--panel:#161b22;--line:#242c36;--text:#e6edf3;--muted:#8b949e;--accent:#4d9fff;--ok:#3fb950;--warn:#d29922;--bad:#f85149}
*{box-sizing:border-box}
body{margin:0;background:var(--bg);color:var(--text);font:15px/1.5 ui-sans-serif,system-ui,-apple-system,"Segoe UI",sans-serif}
header.bar{display:flex;flex-wrap:wrap;gap:.6rem 1.5rem;align-items:baseline;padding:.7rem 1.25rem;background:var(--panel);border-bottom:1px solid var(--line)}
header.bar .brand{font-weight:600;letter-spacing:.02em}
header.bar nav{display:flex;gap:1.1rem}
header.bar a{color:var(--muted);text-decoration:none;padding-bottom:2px;border-bottom:2px solid transparent}
header.bar a:hover{color:var(--text)}
header.bar a.active{color:var(--text);border-bottom-color:var(--accent)}
header.bar form{margin:0 0 0 auto}
nav.tabs{display:flex;gap:.15rem;padding:0 1.25rem;background:var(--panel);border-bottom:1px solid var(--line)}
nav.tabs a{color:var(--muted);text-decoration:none;padding:.55rem .85rem;margin-bottom:-1px;border-bottom:2px solid transparent}
nav.tabs a:hover{color:var(--text)}
nav.tabs a.active{color:var(--text);border-bottom-color:var(--accent)}
button.link{background:none;border:0;padding:0;color:var(--muted);cursor:pointer;font:inherit}
button.link:hover{color:var(--text)}
main{max-width:70rem;margin:0 auto;padding:1.4rem 1.25rem 4rem}
h1{font-size:1.3rem;margin:0 0 1.1rem;font-weight:600}
h2{font-size:1rem;margin:2rem 0 .5rem;font-weight:600;color:var(--text)}
p{margin:.4rem 0}
a{color:var(--accent)}
table{width:100%;border-collapse:collapse;font-size:.9rem}
th,td{text-align:left;padding:.45rem .55rem;border-bottom:1px solid var(--line);vertical-align:top}
th{color:var(--muted);font-weight:500;white-space:nowrap}
td.nowrap,th.nowrap{white-space:nowrap}
td.num{text-align:right;font-variant-numeric:tabular-nums}
code,.mono{font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:.86em}
.muted{color:var(--muted)}
.small{font-size:.85rem}
input,button,select{font:inherit;color:inherit}
input[type=text],input[type=email],input[type=number]{background:#0b0e13;border:1px solid var(--line);border-radius:6px;padding:.35rem .5rem;min-width:0}
input:focus{outline:2px solid var(--accent);outline-offset:-1px}
button{background:#21262d;border:1px solid var(--line);border-radius:6px;padding:.35rem .7rem;cursor:pointer}
button:hover{border-color:#3d4655}
button.primary{background:#1f6feb;border-color:#1f6feb}
button.primary:hover{background:#2b7cf5}
button.danger{color:var(--bad)}
form.inline{display:flex;gap:.7rem;flex-wrap:wrap;align-items:flex-end;margin:0}
label{display:flex;flex-direction:column;gap:.25rem;font-size:.82rem;color:var(--muted)}
label.inline{flex-direction:row;align-items:center;gap:.4rem}
.notice{border:1px solid var(--line);border-left:3px solid var(--accent);background:var(--panel);padding:.65rem .85rem;border-radius:6px;margin:0 0 1rem}
.notice.bad{border-left-color:var(--bad)}
.notice.good{border-left-color:var(--ok)}
.badge{font-size:.76rem;padding:.05rem .45rem;border-radius:999px;border:1px solid var(--line);color:var(--muted);white-space:nowrap}
.badge.ok{color:var(--ok);border-color:#1f4d2c}
.badge.warn{color:var(--warn);border-color:#4d3a12}
.badge.bad{color:var(--bad);border-color:#5b2020}
.copyrow{display:flex;gap:.4rem;align-items:center;max-width:32rem}
.copyrow input{flex:1;min-width:0;font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:.8rem}
.table-tools{display:flex;gap:.6rem;align-items:center;margin:0 0 .6rem;flex-wrap:wrap}
.empty{color:var(--muted);padding:.6rem 0}
"#;

fn links(items: &[NavItem], active: &str) -> String {
  items
    .iter()
    .map(|(key, href, label)| {
      let class = if *key == active { " class=\"active\"" } else { "" };
      format!("<a href=\"{href}\"{class}>{label}</a>")
    })
    .collect()
}

/// A page with navigation and the "angemeldet als" line — the admin layout.
/// `sub` renders the tab row of an area below the header.
pub fn page(
  nav: &[NavItem],
  active: &str,
  sub: Option<SubNav>,
  login: &str,
  title: &str,
  body: &str,
) -> String {
  let nav = links(nav, active);
  let sub = match sub {
    Some(SubNav { items, active }) => format!("<nav class=\"tabs\">{}</nav>", links(items, active)),
    None => String::new(),
  };
  format!(
    "<!doctype html><html lang=\"de\"><head><meta charset=\"utf-8\">\
     <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
     <meta name=\"robots\" content=\"noindex\"><title>{title} · Fling Chess Verwaltung</title>\
     <style>{STYLE}</style></head><body>\
     <header class=\"bar\"><span class=\"brand\">Fling Chess</span><nav>{nav}</nav>\
     <span class=\"muted small\">angemeldet als <strong>{login}</strong></span>\
     <form method=\"post\" action=\"/auth/logout\">\
     <button class=\"link\" type=\"submit\">Abmelden</button></form>\
     </header>{sub}<main><h1>{title}</h1>{body}</main></body></html>",
    title = escape(title),
    login = escape(login),
  )
}

/// A page without navigation: errors before (or instead of) a login.
pub fn bare_page(title: &str, body: &str) -> String {
  format!(
    "<!doctype html><html lang=\"de\"><head><meta charset=\"utf-8\">\
     <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
     <meta name=\"robots\" content=\"noindex\"><title>{title} · Fling Chess Verwaltung</title>\
     <style>{STYLE}</style></head><body><main><h1>{title}</h1>{body}</main></body></html>",
    title = escape(title),
  )
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn html_is_escaped() {
    assert_eq!(
      escape("<script>alert(\"x\") & 'y'</script>"),
      "&lt;script&gt;alert(&quot;x&quot;) &amp; &#39;y&#39;&lt;/script&gt;"
    );
    assert_eq!(escape("Wurf-Test"), "Wurf-Test");
    // a value that would break out of an attribute
    assert_eq!(escape("\" onmouseover=\"x"), "&quot; onmouseover=&quot;x");
  }

  #[test]
  fn the_layout_escapes_the_login() {
    let nav: [NavItem; 1] = [("invites", "/admin/invites", "Einladungen")];
    let html = page(&nav, "invites", None, "<b>x</b>", "Einladungen", "<p>ok</p>");
    assert!(html.contains("&lt;b&gt;x&lt;/b&gt;"));
    assert!(!html.contains("<b>x</b>"));
    assert!(html.contains("class=\"active\""));
    // the logout form posts to the login module, not into the admin area
    assert!(html.contains("action=\"/auth/logout\""));
    // no tabs without a sub navigation
    assert!(!html.contains("nav class=\"tabs\""));
  }

  #[test]
  fn a_sub_navigation_renders_as_tabs_with_the_active_one_marked() {
    let nav: [NavItem; 1] = [("measurements", "/admin/invites", "Messungen")];
    let tabs: [NavItem; 2] = [
      ("invites", "/admin/invites", "Einladungen"),
      ("measurements", "/admin/measurements", "Ergebnisse"),
    ];
    let sub = SubNav {
      items: &tabs,
      active: "measurements",
    };
    let html = page(&nav, "measurements", Some(sub), "chef", "Ergebnisse", "");
    assert!(html.contains("nav class=\"tabs\""));
    assert!(html.contains("<a href=\"/admin/measurements\" class=\"active\">Ergebnisse</a>"));
    assert!(html.contains("<a href=\"/admin/invites\">Einladungen</a>"));
  }
}
