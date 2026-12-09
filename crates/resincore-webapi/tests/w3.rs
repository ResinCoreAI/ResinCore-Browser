//! WP-W3: the Web API library (URL, encoding, crypto, abort, fetch, XHR, storage, history,
//! location navigation, cookies) over a realm with recording hooks.

use std::sync::{Arc, Mutex};

use resincore_script::vm::{EvalError, RuntimeLimits};
use resincore_webapi::{
    ConsoleLevel, DocumentInfo, FetchRequest, FetchResponse, HostHooks, StorageChange, TaskId,
    TaskSource, TimerId, WebRealm,
};

#[derive(Default)]
struct Log {
    fetches: Vec<FetchRequest>,
    aborted: Vec<u32>,
    cookies: Vec<String>,
    storage: Vec<(bool, StorageChange)>,
    navigations: Vec<(String, bool)>,
    urls: Vec<(String, bool)>,
    go: Vec<i32>,
    console: Vec<String>,
}

struct Hooks(Arc<Mutex<Log>>);

impl HostHooks for Hooks {
    fn now(&self) -> f64 {
        0.0
    }
    fn console(&mut self, _level: ConsoleLevel, message: &str) {
        self.0.lock().unwrap().console.push(message.to_owned());
    }
    fn set_timer(&mut self, _id: TimerId, _delay_ms: u32, _repeat: bool) {}
    fn clear_timer(&mut self, _id: TimerId) {}
    fn request_animation_frame(&mut self) {}
    fn queue_task(&mut self, _source: TaskSource, _task: TaskId) {}
    fn fetch(&mut self, request: &FetchRequest) -> bool {
        self.0.lock().unwrap().fetches.push(request.clone());
        !request.url.contains("refused")
    }
    fn abort_fetch(&mut self, id: u32) {
        self.0.lock().unwrap().aborted.push(id);
    }
    fn cookie(&mut self) -> String {
        self.0.lock().unwrap().cookies.join("; ")
    }
    fn set_cookie(&mut self, value: &str) {
        let pair = value.split(';').next().unwrap_or("").trim().to_owned();
        self.0.lock().unwrap().cookies.push(pair);
    }
    fn storage(&mut self, session: bool) -> Vec<(String, String)> {
        if session {
            Vec::new()
        } else {
            vec![("theme".into(), "dark".into())]
        }
    }
    fn storage_changed(&mut self, session: bool, change: &StorageChange) {
        self.0
            .lock()
            .unwrap()
            .storage
            .push((session, change.clone()));
    }
    fn navigate(&mut self, url: &str, replace: bool) {
        self.0
            .lock()
            .unwrap()
            .navigations
            .push((url.to_owned(), replace));
    }
    fn url_changed(&mut self, url: &str, replace: bool) {
        self.0.lock().unwrap().urls.push((url.to_owned(), replace));
    }
    fn history_go(&mut self, delta: i32) {
        self.0.lock().unwrap().go.push(delta);
    }
}

fn realm() -> (WebRealm, Arc<Mutex<Log>>) {
    let log = Arc::new(Mutex::new(Log::default()));
    let doc = resincore_html::parse_str(
        "<form id=f><input name=q value='a b'><input type=checkbox name=c checked><input type=checkbox name=d><select name=s><option>x<option selected>y</select><button name=b>go</button></form>",
        &resincore_html::ParseOptions::default(),
    )
    .document;
    let mut r =
        WebRealm::new(doc, Box::new(Hooks(log.clone())), RuntimeLimits::default()).expect("realm");
    r.set_document_info(DocumentInfo {
        url: "https://a.test/dir/page?x=1#top".into(),
        ..DocumentInfo::default()
    });
    r.set_history_length(2);
    (r, log)
}

fn eval_str(r: &mut WebRealm, src: &str) -> String {
    match r.eval(src) {
        Ok(v) => r.runtime().display(v),
        Err(EvalError::Thrown { message, .. }) => panic!("{src}: threw {message}"),
        Err(e) => panic!("{src}: {e:?}"),
    }
}

fn eval_true(r: &mut WebRealm, src: &str) {
    assert_eq!(eval_str(r, src), "true", "{src}");
}

#[test]
fn url_and_search_params() {
    let (mut r, _) = realm();
    for src in [
        "new URL('../x?a=1&b=%20c#h', 'https://u:p@ex.test:8080/p/q').href === 'https://u:p@ex.test:8080/x?a=1&b=%20c#h'",
        "new URL('https://ex.test:8080/').origin === 'https://ex.test:8080'",
        "new URL('https://ex.test/a?b=1').searchParams.get('b') === '1'",
        "(function(){ var u = new URL('https://ex.test/a?b=1'); u.searchParams.append('c', 'd e'); return u.href })() === 'https://ex.test/a?b=1&c=d+e'",
        "(function(){ var u = new URL('https://ex.test/a'); u.pathname = 'z/y'; u.hash = 'k'; u.search = 'q=1'; return u.href })() === 'https://ex.test/z/y?q=1#k'",
        "(function(){ try { new URL('nope'); return false } catch (e) { return e instanceof TypeError } })()",
        "URL.canParse('/x', 'https://a.test') && !URL.canParse('/x')",
        "new URLSearchParams('?a=1&a=2&b=%C3%A9+x').getAll('a').join() === '1,2'",
        "new URLSearchParams('b=%C3%A9+x').get('b') === 'é x'",
        "new URLSearchParams({x: 1, y: 'two'}).toString() === 'x=1&y=two'",
        "[...new URLSearchParams([['b','1'],['a','2']])].join(';') === 'b,1;a,2'",
        "(function(){ var p = new URLSearchParams('b=1&a=2&b=0'); p.sort(); return p.toString() })() === 'a=2&b=1&b=0'",
        "JSON.stringify(new URL('https://a.test/')) === '\"https://a.test/\"'",
        "Object.prototype.toString.call(new URL('https://a.test/')) === '[object URL]'",
    ] {
        eval_true(&mut r, src);
    }
}

#[test]
fn encoding_base64_crypto_clone() {
    let (mut r, _) = realm();
    for src in [
        "Array.from(new TextEncoder().encode('aé€')).join() === '97,195,169,226,130,172'",
        "new TextDecoder().decode(new TextEncoder().encode('สวัสดี')) === 'สวัสดี'",
        "new TextDecoder().decode([0xEF,0xBB,0xBF,0x41]) === 'A'",
        "(function(){ try { new TextDecoder('utf-8', {fatal: true}).decode([0xFF]); return false } catch (e) { return e instanceof TypeError } })()",
        "(function(){ var d = new TextDecoder(); return d.decode([0xE0,0xB8], {stream: true}) + d.decode([0x81]) })() === 'ก'",
        "new TextDecoder('latin1').decode([0x80, 0x41]) === '€A'",
        "btoa('hello') === 'aGVsbG8=' && atob('aGVsbG8=') === 'hello' && atob(' aGVs bG8 ') === 'hello'",
        "(function(){ try { btoa('ก'); return false } catch (e) { return e.name === 'InvalidCharacterError' && e instanceof DOMException && e.code === 5 } })()",
        "/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(crypto.randomUUID())",
        "crypto.randomUUID() !== crypto.randomUUID()",
        "(function(){ var o = {a: [1, {b: 2}], d: new Date(5), m: new Map([[1, 2]])}; o.self = o; var c = structuredClone(o); return c !== o && c.a[1].b === 2 && c.self === c && c.d.getTime() === 5 && c.m.get(1) === 2 })()",
        "(function(){ try { structuredClone(function(){}); return false } catch (e) { return e.name === 'DataCloneError' } })()",
    ] {
        eval_true(&mut r, src);
    }
}

#[test]
fn abort_headers_request_response() {
    let (mut r, _) = realm();
    for src in [
        "(function(){ var c = new AbortController(), log = []; c.signal.addEventListener('abort', function(){ log.push(c.signal.reason) }); c.abort('why'); c.abort('again'); return c.signal.aborted && log.join() === 'why' })()",
        "AbortSignal.abort().reason.name === 'AbortError'",
        "(function(){ var h = new Headers({'X-A': ' 1 '}); h.append('x-a', '2'); h.set('B', '3'); return h.get('X-a') === '1, 2' && [...h].join(';') === 'b,3;x-a,1, 2' })()",
        "(function(){ try { new Headers({'bad name': 1}); return false } catch (e) { return e instanceof TypeError } })()",
        "new Request('/api?x', {method: 'post', body: 'hi'}).url === 'https://a.test/api?x'",
        "new Request('/api', {method: 'post', body: 'hi'}).method === 'POST'",
        "new Request('/api', {method: 'post', body: new URLSearchParams('a=1')}).headers.get('content-type') === 'application/x-www-form-urlencoded;charset=UTF-8'",
        "(function(){ try { new Request('/x', {body: 'no'}); return false } catch (e) { return e instanceof TypeError } })()",
        "new Response('x', {status: 201}).ok && new Response(null, {status: 404}).ok === false",
        "Response.json({a: 1}).headers.get('content-type') === 'application/json'",
    ] {
        eval_true(&mut r, src);
    }
    eval_str(
        &mut r,
        "var out = []; new Response('héllo').text().then(function (t) { out.push(t) });\
         var resp = new Response('{\"k\":[1]}'); resp.clone().json().then(function (j) { out.push(j.k[0]) });\
         resp.arrayBuffer().then(function (b) { out.push(b.byteLength === undefined ? b.length : b.byteLength) });\
         resp.text().catch(function (e) { out.push(e instanceof TypeError) });\
         var reader = new Response('abc').body.getReader();\
         reader.read().then(function (r) { out.push(r.value.length, r.done) });",
    );
    assert_eq!(eval_str(&mut r, "out.join()"), "héllo,true,1,9,3,false");
}

#[test]
fn fetch_through_the_host() {
    let (mut r, log) = realm();
    eval_str(
        &mut r,
        "var out = [];\
         fetch('/data.json', {method: 'POST', headers: {'X-Req': 'yes'}, body: 'q=1', credentials: 'include'})\
           .then(function (res) { out.push(res.status, res.ok, res.headers.get('content-type'), res.url, res.redirected, res.type); return res.json() })\
           .then(function (j) { out.push(j.answer) });\
         fetch('https://refused.test/').catch(function (e) { out.push('refused:' + (e instanceof TypeError)) });\
         var c = new AbortController();\
         fetch('/slow', {signal: c.signal}).catch(function (e) { out.push('aborted:' + e.name) });\
         c.abort();",
    );
    {
        let l = log.lock().unwrap();
        assert_eq!(l.fetches.len(), 3);
        let f = &l.fetches[0];
        assert_eq!(
            (f.method.as_str(), f.url.as_str()),
            ("POST", "https://a.test/data.json")
        );
        assert_eq!(f.body.as_deref(), Some(&b"q=1"[..]));
        assert!(f.headers.contains(&("x-req".into(), "yes".into())));
        assert!(
            f.headers
                .contains(&("content-type".into(), "text/plain;charset=UTF-8".into()))
        );
        assert_eq!(f.credentials, resincore_webapi::FetchCredentials::Include);
        assert_eq!(l.aborted, vec![l.fetches[2].id]);
    }
    let id = log.lock().unwrap().fetches[0].id;
    r.deliver_fetch(
        id,
        FetchResponse {
            status: 200,
            status_text: "OK".into(),
            url: "https://a.test/data.json".into(),
            headers: vec![("content-type".into(), "application/json".into())],
            body: br#"{"answer": 42}"#.to_vec(),
            redirected: false,
            opaque: false,
        },
    )
    .expect("deliver");
    r.runtime().run_jobs().expect("jobs");
    assert_eq!(
        eval_str(&mut r, "out.join()"),
        "refused:true,aborted:AbortError,200,true,application/json,https://a.test/data.json,false,basic,42"
    );
}

#[test]
fn xhr_through_the_host() {
    let (mut r, log) = realm();
    eval_str(
        &mut r,
        "var out = []; var x = new XMLHttpRequest();\
         x.onreadystatechange = function () { out.push('rs' + x.readyState) };\
         x.onload = function () { out.push(x.status, x.responseText, x.getResponseHeader('X-Y')) };\
         x.open('GET', 'list?p=1'); x.setRequestHeader('Accept', 'text/plain'); x.send();",
    );
    let req = log.lock().unwrap().fetches[0].clone();
    assert_eq!(req.url, "https://a.test/dir/list?p=1");
    r.deliver_fetch(
        req.id,
        FetchResponse {
            status: 200,
            status_text: "OK".into(),
            url: req.url.clone(),
            headers: vec![("x-y".into(), "z".into())],
            body: b"body".to_vec(),
            ..FetchResponse::default()
        },
    )
    .expect("deliver");
    assert_eq!(eval_str(&mut r, "out.join()"), "rs1,rs2,rs3,rs4,200,body,z");
}

#[test]
fn storage_history_location_cookie_form_data() {
    let (mut r, log) = realm();
    for src in [
        "localStorage.getItem('theme') === 'dark' && localStorage.length === 1",
        "(localStorage.setItem('k', 1), localStorage.k === '1' && 'k' in localStorage)",
        "(localStorage.z = 'v', localStorage.getItem('z') === 'v')",
        "(delete localStorage.z, localStorage.getItem('z') === null)",
        "Object.keys(localStorage).join() === 'theme,k'",
        "sessionStorage.length === 0",
        "(function(){ try { localStorage.setItem('big', 'x'.repeat(6 * 1024 * 1024)); return false } catch (e) { return e.name === 'QuotaExceededError' } })()",
        "history.length === 2",
        "(history.pushState({a: 1}, '', '/next?q'), location.href === 'https://a.test/next?q' && history.state.a === 1 && history.length === 3)",
        "(history.replaceState(null, '', 'rel'), location.pathname === '/rel' && history.length === 3)",
        "(function(){ try { history.pushState(null, '', 'https://other.test/'); return false } catch (e) { return e.name === 'SecurityError' } })()",
        "(document.cookie = 'a=1; path=/', document.cookie = 'b=2', document.cookie === 'a=1; b=2')",
        "(function(){ var f = new FormData(document.getElementById('f')); return [...f].join(';') === 'q,a b;c,on;s,y' })()",
    ] {
        eval_true(&mut r, src);
    }
    eval_str(
        &mut r,
        "var hc = 0; window.addEventListener('hashchange', function () { hc++ });\
         location.hash = 'sec'; location.assign('/elsewhere'); location.replace('https://b.test/'); history.back();",
    );
    assert_eq!(eval_str(&mut r, "hc + ':' + location.hash"), "1:#sec");
    let l = log.lock().unwrap();
    assert_eq!(
        l.storage,
        vec![
            (
                false,
                StorageChange::Set {
                    key: "k".into(),
                    value: "1".into()
                }
            ),
            (
                false,
                StorageChange::Set {
                    key: "z".into(),
                    value: "v".into()
                }
            ),
            (false, StorageChange::Remove("z".into())),
        ]
    );
    assert_eq!(
        l.urls,
        vec![
            ("https://a.test/next?q".into(), false),
            ("https://a.test/rel".into(), true),
            ("https://a.test/rel#sec".into(), false),
        ]
    );
    assert_eq!(
        l.navigations,
        vec![
            ("https://a.test/elsewhere".into(), false),
            ("https://b.test/".into(), true),
        ]
    );
    assert_eq!(l.go, vec![-1]);
    assert!(l.console.is_empty(), "{:?}", l.console);
}
