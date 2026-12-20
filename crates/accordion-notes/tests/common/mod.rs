//! The test server: Notes mounted the way the server mounts it, with two
//! people.

#![allow(dead_code)]

use std::time::Duration;

use accordion_core::coedit::{CoEditing, Timing};
use accordion_core::db::Database;
use accordion_core::events::{Actor, Events, Via};
use accordion_core::identity::{AuthMethod, Client, Identity, NewUser};
use accordion_core::live::Live;
use accordion_core::packs::Packs;
use accordion_core::storage::{ItemKind, Storage};
use accordion_core::takeout::{self, Imports, Takeout};
use accordion_core::texts::{self, Texts};
use accordion_core::thumbnails::{Thumbnails, Tools};
use accordion_core::transcripts::Transcripts;
use accordion_module::{Module, Services, Stopping};
use accordion_notes::Notes;
use accordion_types::{ItemId, Role, UserId};
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use tokio::sync::watch;
use tower::ServiceExt;

/// Saves quickly, so tests see co-edited notes reach their files.
pub const QUICK: Timing = Timing {
    save_after: Duration::from_millis(200),
    save_at_least_every: Duration::from_secs(2),
    check_access_after: Duration::from_millis(50),
};

pub struct Server {
    _dir: tempfile::TempDir,
    stop: watch::Sender<bool>,
    pub router: Router,
    pub storage: Storage,
    pub identity: Identity,
    pub services: Services,
    pub alex: Person,
    pub sam: Person,
}

pub struct Person {
    pub id: UserId,
    pub bearer: String,
}

pub async fn start() -> Server {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(&dir.path().join("accordion.db")).unwrap();
    let identity = Identity::new(db.clone()).await.unwrap();
    let storage = Storage::open(db.clone(), identity.clone(), &dir.path().join("storage"))
        .await
        .unwrap();
    // Notes never makes thumbnails or reads text with programs, so these
    // point nowhere.
    let thumbnails = Thumbnails::open(
        db.clone(),
        storage.clone(),
        dir.path(),
        Tools::installed("/nonexistent"),
    )
    .await
    .unwrap();
    let texts = Texts::open(
        db.clone(),
        storage.clone(),
        thumbnails.clone(),
        dir.path(),
        texts::Tools::installed("/nonexistent"),
    )
    .await
    .unwrap();
    let events = Events::open(db.clone()).await.unwrap();
    // Notes' Keep importer is tested in `keep.rs`, with a sandbox to read
    // archives.
    let takeout = Imports::open(
        db.clone(),
        storage.clone(),
        events.clone(),
        Takeout::new(takeout::Tools::installed("/nonexistent"), dir.path()),
    )
    .await
    .unwrap();
    let services = Services {
        db: db.clone(),
        coediting: CoEditing::open(db.clone(), storage.clone(), identity.clone(), QUICK)
            .await
            .unwrap(),
        identity: identity.clone(),
        storage: storage.clone(),
        events,
        thumbnails,
        texts,
        // Every memo says the same, instead of what whisper.cpp hears.
        transcripts: Transcripts::canned(db.clone(), storage.clone(), dir.path(), |_| {
            Some("Buy milk and bread.".to_owned())
        })
        .await
        .unwrap(),
        live: Live::new(db.clone(), &identity),
        link_origin: watch::channel(None).1,
        server_address: watch::channel(None).1,
        internet: std::sync::Arc::new(accordion_module::internet::Offline),
        takeout,
        // Notes uses no packs.
        packs: Packs::canned(db, dir.path()).await.unwrap(),
    };
    let (stop, router) = start_notes(&services).await;
    Server {
        router,
        // The first account is the server's owner, an admin.
        alex: person(&identity, "alex", Role::Owner).await,
        sam: person(&identity, "sam", Role::User).await,
        identity,
        storage,
        services,
        _dir: dir,
        stop,
    }
}

/// Starts Notes on the server's services, as the server does when it
/// starts or an admin turns Notes on.
async fn start_notes(services: &Services) -> (watch::Sender<bool>, Router) {
    let (stop, stopping) = watch::channel(false);
    let started = Notes
        .start(services.clone(), Stopping::new(stopping))
        .await
        .unwrap();
    // Reminders ringing and memos being transcribed.
    if let Some(background) = started.background {
        tokio::spawn(background);
    }
    let router = Router::new().nest("/api/notes", started.routes.api.unwrap());
    (stop, router)
}

pub async fn person(identity: &Identity, username: &str, role: Role) -> Person {
    let user = identity
        .create_user(NewUser {
            username: username.into(),
            display_name: username.into(),
            role,
            password: "correct horse".into(),
        })
        .await
        .unwrap();
    let (token, _) = identity
        .create_session(user.id, Client::App, "Laptop", AuthMethod::Password)
        .await
        .unwrap();
    Person {
        id: user.id,
        bearer: format!("Bearer {}", token.as_str()),
    }
}

impl Server {
    /// Stops Notes, as the server does when it stops or an admin turns
    /// Notes off. Until `start_notes`, nothing answers at `/api/notes`, and
    /// changes to files reach only storage, as with Notes off.
    pub fn stop_notes(&mut self) {
        self.stop.send_replace(true);
        self.router = Router::new();
    }

    /// Starts Notes again on the same data.
    pub async fn start_notes(&mut self) {
        let (stop, router) = start_notes(&self.services).await;
        self.stop = stop;
        self.router = router;
    }

    pub async fn api(
        &self,
        person: &Person,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/notes{path}"))
            .header("authorization", &person.bearer);
        let body = match body {
            Some(json) => {
                request = request.header("content-type", "application/json");
                Body::from(json.to_string())
            }
            None => Body::empty(),
        };
        let response = self
            .router
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
        };
        (status, value)
    }

    /// A request with raw bytes, for pictures, and the raw reply.
    pub async fn raw(
        &self,
        person: &Person,
        method: &str,
        path: &str,
        body: Vec<u8>,
    ) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        self.raw_with(person, method, path, body, &[]).await
    }

    /// Like `raw`, with headers of its own, such as `Range`.
    pub async fn raw_with(
        &self,
        person: &Person,
        method: &str,
        path: &str,
        body: Vec<u8>,
        headers: &[(&str, &str)],
    ) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/notes{path}"))
            .header("authorization", &person.bearer);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request.body(Body::from(body)).unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, headers, bytes.to_vec())
    }

    /// Storage acting as `person`, the way Drive, WebDAV, or sync would.
    pub fn as_person(&self, person: &Person) -> Storage {
        self.storage
            .acting_as(Actor::person(person.id, Via::WebDav))
    }

    /// Storage acting as one of `person`'s synced devices, the way Drive's
    /// API saves what the desktop app uploads.
    pub fn as_device(&self, person: &Person) -> Storage {
        self.storage.acting_as(Actor::person(person.id, Via::App))
    }

    /// The person's Notes place, beside their My Drive.
    pub async fn notes_folder(&self, person: &Person) -> ItemId {
        self.storage.place_folder(person.id, "notes").await.unwrap()
    }

    pub async fn file_text(&self, id: &str) -> String {
        let id: ItemId = id.parse().unwrap();
        let mut file = self.storage.open_file(id).await.unwrap();
        let mut text = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut file, &mut text)
            .await
            .unwrap();
        text
    }

    pub async fn name_of(&self, id: &str) -> String {
        let id: ItemId = id.parse().unwrap();
        self.storage.item(id).await.unwrap().unwrap().name
    }

    pub async fn list(&self, person: &Person) -> Vec<Value> {
        let (status, body) = self.api(person, "GET", "/notes", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["notes"].as_array().unwrap().clone()
    }
}

pub fn hash_of(item: &accordion_core::storage::Item) -> accordion_core::storage::ContentHash {
    match &item.kind {
        ItemKind::File { blob, .. } => blob.hash,
        ItemKind::Folder => panic!("a folder"),
    }
}
