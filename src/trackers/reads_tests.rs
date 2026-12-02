//! Tests for the project tracking reads fixed after the first live run
//! (issues #304 and #308): a Confluence token of its own, the gateway hint,
//! the auth-failed wording, the silent-empty login, the fail-safe Confluence
//! write list, lossless issue handles, `jql --fields` and `slice --out`.

use super::api::tests::{ok, settings, Script};
use super::api::{check_with, read_with, Client, ReadOpts, DEFAULT_JQL_FIELDS};
use super::http::Response;
use super::{base64, AuthRef, Credential, Ctx, Settings};
use crate::json;

fn env(n: &str) -> Option<String> {
    match n {
        "E" => Some("e@example.com".into()),
        "T" => Some("jira-SENTINEL-token".into()),
        "CT" => Some("conf-SENTINEL-token".into()),
        "P" => Some("pat-SENTINEL-token".into()),
        _ => None,
    }
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/atlassian").join(name)).unwrap()
}

fn unused_ctx<'a>(s: &'a Settings, env: &'a dyn Fn(&str) -> Option<String>) -> Ctx<'a> {
    Ctx { settings: Some(s), db: std::path::Path::new("unused"), lean: None, store: std::path::Path::new("unused"), env }
}

fn check_out(s: &Settings, t: &Script) -> String {
    let mut out = Vec::new();
    check_with(s, &unused_ctx(s, &env), &mut out, t).unwrap();
    String::from_utf8(out).unwrap()
}

fn answer(st: u16, headers: &[(&str, &str)], body: &str) -> Response {
    Response { status: st, headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), body: body.as_bytes().to_vec() }
}

fn header_of(cfg: &str) -> String {
    cfg.lines().find(|l| l.contains("Authorization:")).unwrap_or("").to_string()
}

#[test]
fn confluence_requests_carry_their_own_token_and_jira_keeps_its_own() {
    let s = Settings {
        confluence_auth: Some(AuthRef::Cloud { email_env: "E".into(), token_env: "CT".into() }),
        ..settings("https://two.example.atlassian.net", true)
    };
    let perms = r#"{"permissions":{"CREATE_ISSUES":{"havePermission":false}}}"#;
    let t = Script::new(vec![Ok(ok(&fixture("jira-myself.json"))), Ok(ok(perms)), Ok(ok(&fixture("confluence-user.json")))]);
    let o = check_out(&s, &t);
    assert!(o.contains("env T: present\nenv CT: present"), "{o}");
    let seen = t.seen.borrow();
    let jira = base64(b"e@example.com:jira-SENTINEL-token");
    let conf = base64(b"e@example.com:conf-SENTINEL-token");
    for (_, url, _, cfg) in seen.iter() {
        let h = header_of(cfg);
        if url.contains("/wiki/") {
            assert!(h.contains(&conf) && !h.contains(&jira), "Confluence {url}: {h}");
        } else {
            assert!(h.contains(&jira) && !h.contains(&conf), "Jira {url}: {h}");
        }
    }
    assert_eq!(seen.iter().filter(|r| r.1.contains("/wiki/")).count(), 1, "one Confluence request");
    // The config: confluence_token_env alone takes email_env's email; an
    // email of its own needs a token beside it; not with a PAT.
    let cfg = |x: &str| Settings::from_config(Some(&json::parse(x).unwrap()));
    let c = cfg(r#"{"atlassian": {"site": "https://x.atlassian.net", "email_env": "E", "token_env": "T", "confluence_token_env": "CT"}}"#)
        .unwrap()
        .unwrap();
    assert_eq!(c.confluence_auth(), &AuthRef::Cloud { email_env: "E".into(), token_env: "CT".into() });
    assert_eq!(c.env_names(), vec!["E", "T", "CT"]);
    let c = cfg(r#"{"atlassian": {"site": "https://x.atlassian.net", "email_env": "E", "token_env": "T"}}"#).unwrap().unwrap();
    assert_eq!(c.confluence_auth(), &c.auth, "falls back to Jira's");
    assert!(cfg(r#"{"atlassian": {"site": "https://x.atlassian.net", "email_env": "E", "token_env": "T", "confluence_email_env": "CE"}}"#)
        .is_err());
    assert!(cfg(r#"{"atlassian": {"site": "https://x.atlassian.net", "pat_env": "P", "confluence_token_env": "CT"}}"#).is_err());
}

#[test]
fn a_401_on_the_site_url_hints_the_gateway_and_writes_are_unknown() {
    let s = settings("https://gw.example.atlassian.net", true);
    let t = Script::new(vec![Ok(answer(401, &[], "{}")), Ok(answer(401, &[], "{}"))]);
    let o = check_out(&s, &t);
    assert!(o.contains("jira auth: failed") && o.contains("https://api.atlassian.com/ex/jira/<cloud id>"), "{o}");
    assert!(o.contains("https://api.atlassian.com/ex/confluence/<cloud id>/wiki"), "{o}");
    assert!(o.contains("jira writes: unknown (auth failed)") && o.contains("confluence writes: unknown (auth failed)"), "{o}");
    assert!(!o.contains("reads only"), "{o}");
    assert_eq!(t.seen.borrow().len(), 2, "no permission read after a failed login");
    // Not a Cloud host: no gateway hint.
    let s = settings("http://127.0.0.1:9", true);
    let t = Script::new(vec![Ok(answer(401, &[], "{}")), Ok(answer(401, &[], "{}"))]);
    let o = check_out(&s, &t);
    assert!(o.contains("jira writes: unknown (auth failed)") && !o.contains("api.atlassian.com/ex/"), "{o}");
}

#[test]
fn a_200_with_a_failed_login_header_is_an_auth_failure_not_an_empty_result() {
    let s = settings("https://seraph.example.atlassian.net", true);
    let empty = r#"{"issues":[],"isLast":true}"#;
    let t = Script::new(vec![Ok(answer(200, &[("x-seraph-loginreason", "AUTHENTICATED_FAILED")], empty))]);
    let sl = |_d: std::time::Duration| {};
    let c = Client::new(&s, Credential::resolve(&s.auth, &env).unwrap(), &t, &sl);
    let e = c.jql("project = PROJ", 10).unwrap_err();
    assert_eq!(e.status, Some(401), "{e}");
    assert!(e.to_string().contains("AUTHENTICATED_FAILED"), "{e}");
    // A login that worked reads as before.
    let t = Script::new(vec![Ok(answer(200, &[("x-seraph-loginreason", "OK")], empty))]);
    let c = Client::new(&s, Credential::resolve(&s.auth, &env).unwrap(), &t, &sl);
    assert!(c.jql("project = PROJ", 10).is_ok());
    // check: a failed-login whoami is a failed login.
    let t = Script::new(vec![Ok(answer(200, &[("x-seraph-loginreason", "AUTHENTICATED_FAILED")], "{}")), Ok(ok("{}"))]);
    let o = check_out(&s, &t);
    assert!(o.contains("jira auth: failed") && o.contains("jira writes: unknown (auth failed)"), "{o}");
}

#[test]
fn an_unknown_confluence_verb_counts_as_a_possible_write() {
    let s = settings("https://verbs2.example.atlassian.net", true);
    let perms = r#"{"permissions":{"CREATE_ISSUES":{"havePermission":false}}}"#;
    let user =
        r#"{"accountId":"x","operations":[{"operation":"read","targetType":"page"},{"operation":"frobnicate","targetType":"space"}]}"#;
    let t = Script::new(vec![Ok(ok(&fixture("jira-myself.json"))), Ok(ok(perms)), Ok(ok(user))]);
    let o = check_out(&s, &t);
    assert!(!o.contains("confluence writes: reads only"), "{o}");
    assert!(o.contains("confluence writes: possibly; operations atlas does not know, counted as writes: frobnicate space"), "{o}");
}

/// A temp folder for a handle store.
fn store_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("atlas-track-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn an_issue_handle_holds_the_raw_response_as_parseable_json() {
    let s = settings("https://lossless.example.atlassian.net", true);
    let dir = store_dir("lossless");
    let db = dir.join("atlas.db");
    let ctx = Ctx { settings: Some(&s), db: &db, lean: None, store: &dir, env: &env };
    // The fixture, with the account's own email as a field value and an
    // echoed request header, as a proxy might add.
    let mut raw = json::parse(&fixture("jira-issue.json")).unwrap();
    let echoed = format!("Basic {}", base64(b"e@example.com:jira-SENTINEL-token"));
    if let Some(m) = raw.as_object_mut() {
        m.insert("echo".into(), json::Value::String(echoed.clone()));
    }
    if let Some(f) = raw.as_object_mut().and_then(|m| m.get_mut("fields")).and_then(json::Value::as_object_mut) {
        f.insert("ownerEmail".into(), json::Value::String("e@example.com".into()));
    }
    let body = json::to_string(&raw);
    let t = Script::new(vec![Ok(ok(&body))]);
    let mut out = Vec::new();
    read_with(&s, &ctx, &mut out, "issue", "PROJ-123", &ReadOpts::default(), &t, crate::handles::HintForm::Recall).unwrap();
    let digest = String::from_utf8(out).unwrap();
    let id = digest.split_whitespace().next().unwrap().to_string();
    assert!(digest.contains("item=json") && digest.contains("item=description-md"), "{digest}");
    let h = crate::handles::Handles::open(&db, crate::handles::HandleCfg::from_lean(None)).unwrap();
    let got = h.extract(&id, &crate::handles::Sel::Item("json".into())).unwrap();
    // The JSON item parses, and equals the raw response with only the auth
    // header's value redacted, byte for byte once pretty-printed.
    let parsed = json::parse(&got).expect("the json item parses");
    let mut want = raw.clone();
    if let Some(m) = want.as_object_mut() {
        m.insert("echo".into(), json::Value::String("Basic [redacted]".into()));
    }
    assert_eq!(got.trim_end(), json::to_string_pretty(&want));
    assert_eq!(parsed, want);
    assert_eq!(parsed.pointer("/fields/ownerEmail").and_then(json::Value::as_str), Some("e@example.com"));
    let whole = h.extract(&id, &crate::handles::Sel::Whole).unwrap();
    for f in ["jira-SENTINEL-token", echoed.as_str(), base64(b"jira-SENTINEL-token").as_str()] {
        assert!(!whole.contains(f), "{f} in the handle");
    }
    let md = h.extract(&id, &crate::handles::Sel::Item("description-md".into())).unwrap();
    assert!(md.contains("## Steps to reproduce") && !md.contains("--- markdown") && json::parse(&md).is_err(), "{md}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn jql_fields_pass_through_and_a_bad_list_is_refused() {
    let s = settings("https://fields.example.atlassian.net", true);
    let sl = |_d: std::time::Duration| {};
    let page = r#"{"issues":[],"isLast":true}"#;
    let t = Script::new(vec![Ok(ok(page)), Ok(ok(page)), Ok(ok(page))]);
    let c = Client::new(&s, Credential::resolve(&s.auth, &env).unwrap(), &t, &sl);
    c.jql_fields("project = PROJ", 5, Some("*all")).unwrap();
    c.jql_fields("project = PROJ", 5, Some("description,labels,customfield_10020")).unwrap();
    c.jql("project = PROJ", 5).unwrap();
    assert!(c.jql_fields("project = PROJ", 5, Some("a b")).is_err());
    let seen = t.seen.borrow();
    assert_eq!(seen.len(), 3, "the bad list sent nothing");
    assert!(seen[0].1.contains("&fields=%2Aall"), "{}", seen[0].1);
    assert!(seen[1].1.contains("&fields=description%2Clabels%2Ccustomfield_10020"), "{}", seen[1].1);
    assert!(seen[2].1.contains(&format!("&fields={DEFAULT_JQL_FIELDS}")), "{}", seen[2].1);
}

#[test]
fn slice_out_writes_the_whole_handle_past_the_cap() {
    let dir = store_dir("sliceout");
    let db = dir.join("atlas.db");
    let mut h = crate::handles::Handles::open(&db, crate::handles::HandleCfg::from_lean(None)).unwrap();
    let text: String = (1..=2000).map(|i| format!("line {i} of a long stored output\n")).collect();
    assert!(text.len() > 8 * 1024 * 4);
    let meta = crate::handles::Meta {
        kind: "run".into(),
        label: "long".into(),
        cmd: "x".into(),
        cwd: String::new(),
        session: String::new(),
        exit_code: None,
        ms: None,
    };
    let row = h.put(text.as_bytes(), &meta).unwrap();
    drop(h);
    let file = dir.join("out.txt");
    let args = vec![row.id.clone(), "--out".into(), file.display().to_string()];
    crate::handles::cli(args, &db, None).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text, "the whole text, unnumbered");
    let args = vec![row.id.clone(), "--lines".into(), "10-12".into(), "--out".into(), file.display().to_string()];
    crate::handles::cli(args, &db, None).unwrap();
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "line 10 of a long stored output\nline 11 of a long stored output\nline 12 of a long stored output\n"
    );
    let args = vec![row.id.clone(), "--grep".into(), "x".into(), "--out".into(), file.display().to_string()];
    assert!(crate::handles::cli(args, &db, None).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A read prints its hint in the form it is given: the `atlas slice`
/// command for a terminal, `recall` otherwise (issue 307).
#[test]
fn a_read_prints_its_hint_in_the_given_form() {
    use crate::handles::HintForm;
    let s = settings("https://hintform.example.atlassian.net", true);
    let dir = store_dir("hintform");
    let db = dir.join("atlas.db");
    let ctx = Ctx { settings: Some(&s), db: &db, lean: None, store: &dir, env: &env };
    let read = |form: HintForm| {
        let t = Script::new(vec![Ok(ok(&fixture("jira-search-1.json")))]);
        let mut out = Vec::new();
        read_with(&s, &ctx, &mut out, "jql", "project = PROJ", &ReadOpts::default(), &t, form).unwrap();
        String::from_utf8(out).unwrap()
    };
    let cli = read(HintForm::Cli);
    let last = cli.trim_end().lines().last().unwrap();
    assert!(last.starts_with("atlas slice h:") && last.contains(" --lines A-B | --grep RE"), "{cli}");
    assert!(!cli.contains("recall h:"), "{cli}");
    let recall = read(HintForm::Recall);
    let last = recall.trim_end().lines().last().unwrap();
    assert!(last.starts_with("recall h:") && last.contains(" lines=A-B | grep=RE"), "{recall}");
    let _ = std::fs::remove_dir_all(&dir);
}

fn extra(s: &Settings, t: &Script, word: &str, args: &[&str]) -> (Result<std::process::ExitCode, String>, String) {
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    let mut out = Vec::new();
    let r = super::api::issue_extra_with(s, &unused_ctx(s, &env), &mut out, word, &args, t);
    (r, String::from_utf8(out).unwrap())
}

#[test]
fn comments_are_every_page_as_text_with_mentions_and_list_items() {
    let s = settings("https://c.example.atlassian.net", true);
    let t = Script::new(vec![Ok(ok(&fixture("jira-comments-1.json"))), Ok(ok(&fixture("jira-comments-2.json")))]);
    let (r, o) = extra(&s, &t, "comments", &["PROJ-12"]);
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(
        o,
        "--- 900001 Ada Example 2026-11-30T09:12\ncc @Bob Sample done\n\n- one\n- two\n--- 900002 Bob Sample 2026-11-30T10:00\nline one\nline two\n--- 900003 Ada Example 2026-11-30T11:30\nsee `x()`\n"
    );
    let seen = t.seen.borrow();
    assert_eq!(seen.len(), 2);
    assert!(seen[0].1.ends_with("/rest/api/3/issue/PROJ-12/comment?startAt=0&maxResults=100&orderBy=created"), "{}", seen[0].1);
    assert!(seen[1].1.ends_with("/rest/api/3/issue/PROJ-12/comment?startAt=2&maxResults=100&orderBy=created"), "{}", seen[1].1);
    assert!(seen.iter().all(|x| x.0 == "GET"));
    // A malformed key sends nothing.
    let t = Script::new(vec![]);
    assert!(extra(&s, &t, "comments", &["PROJ 12"]).0.is_err());
    assert!(t.seen.borrow().is_empty());
}

#[test]
fn attachments_list_and_save_only_safe_names_and_drop_the_credential_off_site() {
    let s = settings("https://a.example.atlassian.net", true);
    let list = r#"{"fields":{"attachment":[
        {"id":"10001","filename":"mockup.png","mimeType":"image/png","size":4},
        {"id":"10002","filename":"../escape.txt","mimeType":"text/plain","size":1},
        {"id":"10003","filename":"a\\b.txt","mimeType":"text/plain","size":1}]}}"#;
    // Listing only: one GET of the attachment field.
    let t = Script::new(vec![Ok(ok(list))]);
    let (r, o) = extra(&s, &t, "attachments", &["PROJ-780"]);
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(o, "10001\tmockup.png\timage/png\t4\n10002\t../escape.txt\ttext/plain\t1\n10003\ta\\b.txt\ttext/plain\t1\n");
    assert!(t.seen.borrow()[0].1.ends_with("/rest/api/3/issue/PROJ-780?fields=attachment"));
    // --out: the site redirects to its media store; the file lands in DIR, the
    // names that would leave DIR are refused and never fetched, and the exit is a failure.
    let dir = std::env::temp_dir().join(format!("atlas-trk-att-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let png = Response { status: 200, headers: vec![], body: vec![0x89, b'P', b'N', b'G'] };
    let t = Script::new(vec![Ok(ok(list)), Ok(answer(303, &[("location", "https://media.example.com/file/abc?token=x")], "")), Ok(png)]);
    let d = dir.display().to_string();
    let (r, o) = extra(&s, &t, "attachments", &["PROJ-780", "--out", &d]);
    assert_eq!(r, Ok(std::process::ExitCode::FAILURE), "{o}");
    assert_eq!(std::fs::read(dir.join("mockup.png")).unwrap(), vec![0x89, b'P', b'N', b'G']);
    assert!(o.contains(&format!("10001\tmockup.png\timage/png\t4\t-> {}", dir.join("mockup.png").display())), "{o}");
    assert!(
        o.contains("10002\t../escape.txt\ttext/plain\t1\tnot saved:") && o.contains("10003\ta\\b.txt\ttext/plain\t1\tnot saved:"),
        "{o}"
    );
    assert!(!dir.parent().unwrap().join("escape.txt").exists());
    let seen = t.seen.borrow();
    assert_eq!(seen.len(), 3, "the refused names are never fetched");
    assert!(seen[1].1.ends_with("/rest/api/3/attachment/content/10001") && seen[1].2, "the site gets the credential");
    assert!(seen[2].1.starts_with("https://media.example.com/") && !seen[2].2, "the media store does not");
    for bad in ["", ".", "..", "a/b", "a\\b", "x..y", "nul\0"] {
        assert!(!super::api::safe_file_name(bad), "{bad:?}");
    }
    assert!(super::api::safe_file_name("Screen Shot 2026-11-30 at 9.12.44 AM.png"));
    let _ = std::fs::remove_dir_all(&dir);
    // Data Center: the file's path names it.
    let dc = settings("https://jira.example.com", false);
    let t = Script::new(vec![
        Ok(ok(r#"{"fields":{"attachment":[{"id":"7","filename":"a b.png","mimeType":"image/png","size":1}]}}"#)),
        Ok(ok("x")),
    ]);
    let dir2 = std::env::temp_dir().join(format!("atlas-trk-att-dc-{}", std::process::id()));
    let (r, _) = extra(&dc, &t, "attachments", &["PROJ-1", "--out", &dir2.display().to_string()]);
    assert!(r.is_ok(), "{r:?}");
    assert!(t.seen.borrow()[1].1.ends_with("/secure/attachment/7/a%20b.png"), "{}", t.seen.borrow()[1].1);
    let _ = std::fs::remove_dir_all(&dir2);
}

#[test]
fn a_signed_redirect_s_query_stays_out_of_the_debug_lines() {
    let s = settings("https://a.example.atlassian.net", true);
    let redirect = answer(303, &[("location", "https://media.example.com/file/abc?token=SIGNED-SENTINEL")], "");
    let t = Script::new(vec![Ok(redirect), Ok(ok("x"))]);
    let sl = |_: std::time::Duration| {};
    let mut c = Client::new(&s, Credential::resolve(&s.auth, &env).unwrap(), &t, &sl);
    c.debug = true;
    c.attachment("10001", "a.png").unwrap();
    let log = c.debug_log.borrow().join("\n");
    assert!(log.contains("> GET https://media.example.com/file/abc\n"), "{log}");
    assert!(!log.contains("SIGNED-SENTINEL"), "{log}");
    // On the site the query is kept: it holds no secret, and a JQL read needs it to debug.
    assert!(log.contains("> GET https://a.example.atlassian.net/rest/api/3/attachment/content/10001"), "{log}");
}

/// A file link, or `false` where this process may not make one (Windows
/// without developer mode or the privilege).
fn link_file(target: &std::path::Path, link: &std::path::Path) -> bool {
    #[cfg(unix)]
    let r = std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    let r = std::os::windows::fs::symlink_file(target, link);
    #[cfg(not(any(unix, windows)))]
    let r: std::io::Result<()> = Err(std::io::ErrorKind::Unsupported.into());
    r.is_ok()
}

#[test]
fn a_symlink_already_at_the_name_is_replaced_not_followed() {
    let s = settings("https://a.example.atlassian.net", true);
    let root = std::env::temp_dir().join(format!("atlas-trk-link-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("out");
    std::fs::create_dir_all(&dir).unwrap();
    let outside = root.join("precious.txt");
    std::fs::write(&outside, "keep me").unwrap();
    if !link_file(&outside, &dir.join("mockup.png")) {
        eprintln!("SKIPPED a_symlink_already_at_the_name_is_replaced_not_followed: this process cannot make a file link");
        let _ = std::fs::remove_dir_all(&root);
        return;
    }
    let list = r#"{"fields":{"attachment":[{"id":"10001","filename":"mockup.png","mimeType":"image/png","size":3}]}}"#;
    let t = Script::new(vec![Ok(ok(list)), Ok(ok("PNG"))]);
    let (r, o) = extra(&s, &t, "attachments", &["PROJ-780", "--out", &dir.display().to_string()]);
    assert!(r.is_ok(), "{r:?} {o}");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep me");
    let meta = std::fs::symlink_metadata(dir.join("mockup.png")).unwrap();
    assert!(meta.file_type().is_file(), "the link was replaced by the file");
    assert_eq!(std::fs::read(dir.join("mockup.png")).unwrap(), b"PNG");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no part file left behind");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn file_names_that_windows_would_redirect_or_reserve_are_refused() {
    for bad in [
        "C:x", "notes:v2.txt", "NUL.txt", "con", "Con.tar.gz", "COM1", "lpt9.log", "AUX ", "a.", "a ", "a<b", "a>b", "a\"b", "a|b", "a?b", "a*b",
        "x\u{1b}[31m",
    ] {
        assert!(!super::api::safe_file_name(bad), "{bad:?}");
    }
    for good in ["com10.txt", "console.log", "nul_x", "a.b", "report (1).pdf"] {
        assert!(super::api::safe_file_name(good), "{good:?}");
    }
}

#[test]
fn a_second_attachment_with_the_same_name_keeps_both_files_and_printed_text_loses_escapes() {
    let s = settings("https://a.example.atlassian.net", true);
    let list = r#"{"fields":{"attachment":[
        {"id":"10001","filename":"image.png","mimeType":"image/png","size":1},
        {"id":"10002","filename":"IMAGE.png","mimeType":"image/png","size":1},
        {"id":"10003","filename":"x\u001b[31m.png","mimeType":"image/png","size":1}]}}"#;
    let t = Script::new(vec![
        Ok(ok(list)),
        Ok(answer(200, &[], "one")),
        Ok(answer(200, &[], "two")),
    ]);
    let dir = std::env::temp_dir().join(format!("atlas-trk-dup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (r, o) = extra(&s, &t, "attachments", &["PROJ-1", "--out", &dir.display().to_string()]);
    assert_eq!(r, Ok(std::process::ExitCode::FAILURE), "{o}");
    assert_eq!(std::fs::read(dir.join("image.png")).unwrap(), b"one");
    assert_eq!(std::fs::read(dir.join("10002-IMAGE.png")).unwrap(), b"two", "{o}");
    assert!(!o.contains('\u{1b}'), "{o:?}");
    let _ = std::fs::remove_dir_all(&dir);
    // Comment text and author names lose terminal escapes, keep newlines.
    let c = r#"{"total":1,"comments":[{"id":"1","author":{"displayName":"A\u001b[2Jda"},"created":"2026-11-30T09:12:44.123-0600","body":"hi\u001b]0;x\u0007\nthere"}]}"#;
    let t = Script::new(vec![Ok(ok(c))]);
    let (r, o) = extra(&s, &t, "comments", &["PROJ-1"]);
    assert!(r.is_ok(), "{r:?}");
    assert!(!o.contains('\u{1b}') && !o.contains('\u{7}') && o.contains("hi") && o.contains("\nthere"), "{o:?}");
}
