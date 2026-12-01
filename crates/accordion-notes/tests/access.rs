//! Who may use each of Notes' addresses, as decision 31's testing section
//! asks: the owner, an editor, a viewer, a commenter (whom Notes treats as
//! a viewer), and someone the note isn't shared with, for every address
//! and the WebSocket, and nobody signed out.

mod common;

use std::collections::BTreeSet;

use accordion_core::storage::ShareLevel;
use accordion_types::{ItemId, Role};
use axum::http::StatusCode;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::{self, client::IntoClientRequest};

use common::*;

/// Who may use an address.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Needs {
    Viewer,
    Editor,
    /// Only the note's owner. Moving a note to the trash, and anything in
    /// the trash, acts on the person's own notes, so to everyone else the
    /// note isn't there, even to those it's shared with.
    Owner,
    /// Everyone, each with their own: their notes, labels, and settings.
    Own,
    /// Admins, for settings that are the server's.
    Admin,
}

/// What one case's request works on, made fresh for each person, so that
/// one person's change doesn't decide the next one's answer.
struct Fixture {
    n: usize,
    /// Alex's note, shared with everyone but Lee.
    note: String,
    /// The path of a picture the note shows.
    picture: String,
    /// Another note of Alex's, in the trash.
    trashed: String,
    /// A label the person made for themselves.
    label: String,
}

struct Case {
    method: &'static str,
    /// The address as `routes` writes it, to check that every address has a
    /// case.
    route: &'static str,
    needs: Needs,
    request: fn(&Fixture) -> (String, Option<Value>),
}

/// Bytes that start like a JPEG, which is all Notes looks at.
const PHOTO: &[u8] = b"\xff\xd8\xff\xe0 a photo";

/// Bytes that start like a WebM recording.
const MEMO: &[u8] = b"\x1a\x45\xdf\xa3 a memo";

fn cases() -> Vec<Case> {
    use Needs::*;
    macro_rules! case {
        ($method:literal, $route:literal, $needs:expr, |$f:ident| $path:expr) => {
            case!($method, $route, $needs, |$f| $path, None)
        };
        ($method:literal, $route:literal, $needs:expr, |$f:ident| $path:expr, $body:expr) => {
            Case {
                method: $method,
                route: $route,
                needs: $needs,
                request: |#[allow(unused_variables)] $f: &Fixture| ($path, $body),
            }
        };
    }
    vec![
        case!("GET", "/notes", Own, |f| "/notes".into()),
        case!(
            "POST",
            "/notes",
            Own,
            |f| "/notes".into(),
            Some(json!({ "body": format!("New {}", f.n) }))
        ),
        case!("GET", "/notes/{id}", Viewer, |f| format!(
            "/notes/{}",
            f.note
        )),
        // Changing the text or title. A viewer's own pins, archive, and
        // labels on it are theirs to change, which `shared_notes_show_for_
        // both_with_each_persons_choices` in `api.rs` checks.
        case!(
            "PUT",
            "/notes/{id}",
            Editor,
            |f| format!("/notes/{}", f.note),
            Some(json!({ "title": format!("Renamed {}", f.n) }))
        ),
        case!("DELETE", "/notes/{id}", Owner, |f| format!(
            "/notes/{}",
            f.note
        )),
        // Checked through a real WebSocket in `every_address_checks_access`.
        case!("GET", "/notes/{id}/live", Viewer, |f| format!(
            "/notes/{}/live",
            f.note
        )),
        case!("POST", "/notes/{id}/images", Editor, |f| format!(
            "/notes/{}/images?name=Photo.jpg",
            f.note
        )),
        case!("POST", "/notes/{id}/memos", Editor, |f| format!(
            "/notes/{}/memos?name=Memo.webm",
            f.note
        )),
        case!("GET", "/notes/{id}/image", Viewer, |f| image_address(
            &f.note, &f.picture
        )),
        case!("DELETE", "/notes/{id}/image", Editor, |f| image_address(
            &f.note, &f.picture
        )),
        // Reminders are each person's own, on any note they can open.
        case!(
            "PUT",
            "/notes/{id}/reminder",
            Viewer,
            |f| format!("/notes/{}/reminder", f.note),
            Some(json!({ "local": "2030-01-02T18:30", "zone": "Europe/Amsterdam" }))
        ),
        case!("DELETE", "/notes/{id}/reminder", Viewer, |f| format!(
            "/notes/{}/reminder",
            f.note
        )),
        case!(
            "POST",
            "/notes/{id}/reminder/snooze",
            Viewer,
            |f| format!("/notes/{}/reminder/snooze", f.note),
            Some(json!({ "until": in_two_hours() }))
        ),
        case!("POST", "/notes/{id}/reminder/done", Viewer, |f| format!(
            "/notes/{}/reminder/done",
            f.note
        )),
        case!("GET", "/trash", Own, |f| "/trash".into()),
        case!("DELETE", "/trash", Own, |f| "/trash".into()),
        case!("DELETE", "/trash/{id}", Owner, |f| format!(
            "/trash/{}",
            f.trashed
        )),
        case!("POST", "/trash/{id}/restore", Owner, |f| format!(
            "/trash/{}/restore",
            f.trashed
        )),
        case!("GET", "/labels", Own, |f| "/labels".into()),
        case!(
            "POST",
            "/labels",
            Own,
            |f| "/labels".into(),
            Some(json!({ "name": format!("Garden {}", f.n) }))
        ),
        case!(
            "PUT",
            "/labels/{name}",
            Own,
            |f| format!("/labels/{}", f.label),
            Some(json!({ "name": format!("Chores {}", f.n) }))
        ),
        case!("DELETE", "/labels/{name}", Own, |f| format!(
            "/labels/{}",
            f.label
        )),
        case!("GET", "/settings", Own, |f| "/settings".into()),
        case!(
            "PUT",
            "/settings",
            Own,
            |f| "/settings".into(),
            Some(json!({ "start_in": "title", "new_items": "top", "checked_at_bottom": false }))
        ),
        case!("GET", "/transcripts", Admin, |f| "/transcripts".into()),
        case!(
            "PUT",
            "/transcripts",
            Admin,
            |f| "/transcripts".into(),
            Some(json!({ "model": null }))
        ),
        // Everyone recording a memo asks whether it can be transcribed.
        case!("GET", "/transcripts/on", Own, |f| "/transcripts/on".into()),
    ]
}

fn image_address(note: &str, path: &str) -> String {
    format!(
        "/notes/{note}/image?path={}",
        path.replace('%', "%25")
            .replace(' ', "%20")
            .replace('/', "%2F")
    )
}

fn in_two_hours() -> String {
    let now = jiff::Timestamp::now().as_second();
    jiff::Timestamp::from_second(now + 7_200)
        .unwrap()
        .to_string()
}

/// Every method and address that `routes` in `src/api.rs` serves.
fn served() -> BTreeSet<(String, String)> {
    let source = include_str!("../src/api.rs");
    let routes = source.split("fn routes(").nth(1).unwrap();
    let mut served = BTreeSet::new();
    for call in routes.split(".route(").skip(1) {
        let call = call.split(".with_state").next().unwrap();
        let path = call.split('"').nth(1).unwrap();
        for method in ["get", "post", "put", "patch", "delete"] {
            let handler = format!("{method}(");
            let starts = call.match_indices(&handler).any(|(at, _)| {
                at == 0
                    || !call.as_bytes()[at - 1].is_ascii_alphanumeric()
                        && call.as_bytes()[at - 1] != b'_'
            });
            if starts {
                served.insert((method.to_uppercase(), path.to_owned()));
            }
        }
    }
    served
}

#[test]
fn every_address_has_a_case() {
    let listed: BTreeSet<(String, String)> = cases()
        .iter()
        .map(|case| (case.method.to_owned(), case.route.to_owned()))
        .collect();
    let served = served();
    assert!(served.len() > 20, "found only {served:?}");
    let missing: Vec<_> = served.difference(&listed).collect();
    assert!(
        missing.is_empty(),
        "Add a case to `cases` for each new address, saying who may use it: {missing:?}"
    );
    let extra: Vec<_> = listed.difference(&served).collect();
    assert!(extra.is_empty(), "These cases name no address: {extra:?}");
}

struct People {
    lee: Person,
    kim: Person,
    ray: Person,
}

async fn people(server: &Server) -> People {
    People {
        lee: person(&server.identity, "lee", Role::User).await,
        kim: person(&server.identity, "kim", Role::User).await,
        ray: person(&server.identity, "ray", Role::User).await,
    }
}

/// Makes a fresh note of Alex's, shared with everyone but Lee, and what
/// the request as `who` works on: their own label and, when they can open
/// the note, their own reminder on it.
async fn fixture(server: &Server, people: &People, who: &Person, n: usize) -> Fixture {
    let alex = &server.alex;
    let (status, made) = server
        .api(
            alex,
            "POST",
            "/notes",
            Some(json!({ "body": format!("Plans {n}") })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let note = made["id"].as_str().unwrap().to_owned();

    // A picture, shown at the top of the note, so others may see it.
    let (status, _, added) = server
        .raw(
            alex,
            "POST",
            &format!("/notes/{note}/images?name=Photo.jpg"),
            PHOTO.to_vec(),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let added: Value = serde_json::from_slice(&added).unwrap();
    let (_, opened) = server
        .api(alex, "GET", &format!("/notes/{note}"), None)
        .await;
    let body = format!(
        "{}\n{}",
        added["line"].as_str().unwrap(),
        opened["body"].as_str().unwrap()
    );
    let (status, changed) = server
        .api(
            alex,
            "PUT",
            &format!("/notes/{note}"),
            Some(json!({ "base": opened["hash"], "body": body })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{changed}");

    let (_, old) = server
        .api(
            alex,
            "POST",
            "/notes",
            Some(json!({ "body": format!("Old {n}") })),
        )
        .await;
    let trashed = old["id"].as_str().unwrap().to_owned();
    let (status, _) = server
        .api(alex, "DELETE", &format!("/notes/{trashed}"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let note_id: ItemId = note.parse().unwrap();
    for (person, level) in [
        (&server.sam, ShareLevel::Editor),
        (&people.ray, ShareLevel::Commenter),
        (&people.kim, ShareLevel::Viewer),
    ] {
        server
            .as_person(alex)
            .share(note_id, person.id, level, alex.id)
            .await
            .unwrap();
    }

    // Snoozing and finishing need a reminder of the person's own. Lee
    // can't set one, which the cases check.
    if who.id != people.lee.id {
        let (status, set) = server
            .api(
                who,
                "PUT",
                &format!("/notes/{note}/reminder"),
                Some(json!({ "local": "2030-01-02T18:30", "zone": "Europe/Amsterdam" })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{set}");
    }
    let label = format!("Errands {n}");
    let (status, labels) = server
        .api(who, "POST", "/labels", Some(json!({ "name": label })))
        .await;
    assert_eq!(status, StatusCode::OK, "{labels}");

    Fixture {
        n,
        note,
        picture: added["path"].as_str().unwrap().to_owned(),
        trashed,
        label: label.replace(' ', "%20"),
    }
}

/// The status a WebSocket upgrade answers with: 101 once it's open.
async fn upgrade(address: std::net::SocketAddr, person: &Person, path: &str) -> StatusCode {
    let mut request = format!("ws://{address}/api/notes{path}")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", person.bearer.parse().unwrap());
    match tokio_tungstenite::connect_async(request).await {
        Ok(_) => StatusCode::SWITCHING_PROTOCOLS,
        Err(tungstenite::Error::Http(response)) => response.status(),
        Err(err) => panic!("couldn't reach {path}: {err}"),
    }
}

/// A request whose body is a file's bytes: a picture or a memo.
fn upload(route: &str) -> Option<&'static [u8]> {
    match route {
        "/notes/{id}/images" => Some(PHOTO),
        "/notes/{id}/memos" => Some(MEMO),
        _ => None,
    }
}

#[tokio::test]
async fn every_address_checks_access() {
    let server = start().await;
    let people = people(&server).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = server.router.clone();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let mut n = 0;
    for case in cases() {
        let label = format!("{} {}", case.method, case.route);
        // What each person has on Alex's note, and whether they're an
        // admin.
        let everyone = [
            ("lee", &people.lee, None, false),
            ("kim", &people.kim, Some(Needs::Viewer), false),
            ("ray", &people.ray, Some(Needs::Viewer), false),
            ("sam", &server.sam, Some(Needs::Editor), false),
            ("alex", &server.alex, Some(Needs::Owner), true),
        ];
        for (name, person, has, admin) in everyone {
            n += 1;
            let f = fixture(&server, &people, person, n).await;
            let (path, body) = (case.request)(&f);
            let (status, reply) = if case.route.ends_with("/live") {
                (upgrade(address, person, &path).await, Value::Null)
            } else if let Some(bytes) = upload(case.route) {
                let (status, _, reply) =
                    server.raw(person, case.method, &path, bytes.to_vec()).await;
                (
                    status,
                    Value::String(String::from_utf8_lossy(&reply).into()),
                )
            } else {
                server.api(person, case.method, &path, body).await
            };
            let succeeded = status.is_success() || status == StatusCode::SWITCHING_PROTOCOLS;
            match (case.needs, has) {
                (Needs::Own, _) => assert!(
                    succeeded,
                    "{label} as {name}: expected access, got {status}: {reply}"
                ),
                (Needs::Admin, _) if admin => assert!(
                    succeeded,
                    "{label} as {name}: expected access, got {status}: {reply}"
                ),
                (Needs::Admin, _) => {
                    assert_eq!(status, StatusCode::FORBIDDEN, "{label} as {name}: {reply}")
                }
                (needs, Some(has)) if has >= needs => assert!(
                    succeeded,
                    "{label} as {name}: expected access, got {status}: {reply}"
                ),
                // Nobody learns what others have: a note they can't open,
                // or one that isn't among their own, isn't there.
                (Needs::Owner, _) | (_, None) => assert_eq!(
                    status,
                    StatusCode::NOT_FOUND,
                    "{label} as {name}: expected \"not found\": {reply}"
                ),
                (_, Some(_)) => {
                    assert_eq!(status, StatusCode::FORBIDDEN, "{label} as {name}: {reply}")
                }
            }
        }
    }
}

#[tokio::test]
async fn every_address_needs_signing_in() {
    let server = start().await;
    let people = people(&server).await;
    let f = fixture(&server, &people, &server.alex, 1).await;
    let signed_out = Person {
        id: server.alex.id,
        bearer: "Bearer not-a-session".into(),
    };
    for case in cases() {
        let (path, body) = (case.request)(&f);
        let (status, reply) = server.api(&signed_out, case.method, &path, body).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "{} {}: {reply}",
            case.method,
            case.route
        );
    }
}
