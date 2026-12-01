//! Notes changed outside Notes, as decision 31's testing section asks: the
//! index follows changes made over WebDAV and by synced devices, and
//! catches up on changes made while Notes was off.
//!
//! Each change here goes through storage the way Drive saves it: WebDAV's
//! `PUT`, `MOVE`, and `DELETE`, and the desktop app's uploads, renames,
//! and deletes through Drive's API.

mod common;

use accordion_core::storage::Storage;
use accordion_types::ItemId;
use serde_json::{Value, json};

use common::*;

/// The notes' titles and texts, sorted by title.
fn cards(notes: &[Value]) -> Vec<(String, String)> {
    let mut cards: Vec<(String, String)> = notes
        .iter()
        .map(|note| {
            (
                note["title"].as_str().unwrap().to_owned(),
                note["body"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    cards.sort();
    cards
}

fn card(title: &str, body: &str) -> (String, String) {
    (title.to_owned(), body.to_owned())
}

/// Finds the item named `name` in `parent`.
async fn child(storage: &Storage, parent: ItemId, name: &str) -> ItemId {
    storage
        .children(parent)
        .await
        .unwrap()
        .into_iter()
        .find(|item| item.name == name)
        .unwrap_or_else(|| panic!("no {name}"))
        .id
}

#[tokio::test]
async fn webdav_saves_reach_the_list() {
    let server = start().await;
    let top = server.notes_folder(&server.alex).await;
    let dav = server.as_person(&server.alex);

    // A new file put there, as File Explorer or Obsidian over WebDAV does.
    dav.write_file(top, "Groceries.md", &b"Milk"[..])
        .await
        .unwrap();
    assert_eq!(
        cards(&server.list(&server.alex).await),
        [card("Groceries", "Milk")]
    );

    // Saved again in place: a `PUT` over the same name.
    dav.write_file(
        top,
        "Groceries.md",
        &b"---\npinned: true\n---\nMilk\nEggs"[..],
    )
    .await
    .unwrap();
    let notes = server.list(&server.alex).await;
    assert_eq!(cards(&notes), [card("Groceries", "Milk\nEggs")]);
    assert_eq!(notes[0]["pinned"], true);

    // Saved the way many editors save: a new file, the old one deleted,
    // and the new one moved to its name. The note shows once, with the new
    // text, and the file it replaced isn't left in the list.
    let saving = dav
        .write_file(top, "Groceries.md.tmp", &b"Milk\nEggs\nBread"[..])
        .await
        .unwrap();
    assert_eq!(
        cards(&server.list(&server.alex).await),
        [card("Groceries", "Milk\nEggs")],
        "a file that isn't Markdown isn't a note"
    );
    dav.delete(child(&dav, top, "Groceries.md").await)
        .await
        .unwrap();
    dav.move_item(saving.id, top, "Groceries.md").await.unwrap();
    assert_eq!(
        cards(&server.list(&server.alex).await),
        [card("Groceries", "Milk\nEggs\nBread")]
    );

    // Renamed, which renames the note, and moved into a folder.
    let groceries = child(&dav, top, "Groceries.md").await;
    let errands = dav.create_folder(top, "Errands").await.unwrap();
    dav.move_item(groceries, errands.id, "Shopping.md")
        .await
        .unwrap();
    let notes = server.list(&server.alex).await;
    assert_eq!(cards(&notes), [card("Shopping", "Milk\nEggs\nBread")]);
    assert_eq!(notes[0]["folder"], json!(errands.id));

    // Deleted, and back from Drive's trash.
    dav.delete(groceries).await.unwrap();
    assert!(server.list(&server.alex).await.is_empty());
    dav.restore(groceries).await.unwrap();
    assert_eq!(
        cards(&server.list(&server.alex).await),
        [card("Shopping", "Milk\nEggs\nBread")]
    );
}

#[tokio::test]
async fn a_synced_devices_changes_reach_the_list() {
    let server = start().await;
    let (_, made) = server
        .api(
            &server.alex,
            "POST",
            "/notes",
            Some(json!({ "title": "Trip", "body": "Passport" })),
        )
        .await;
    let trip: ItemId = made["id"].as_str().unwrap().parse().unwrap();
    let top = server.notes_folder(&server.alex).await;
    let laptop = server.as_device(&server.alex);

    // Edited on the laptop, then uploaded as a new version of the file.
    let item = server.storage.item(trip).await.unwrap().unwrap();
    laptop
        .write_version(
            trip,
            hash_of(&item),
            &b"---\ntags:\n  - travel\ncolor: blue\n---\nPassport\nTickets"[..],
        )
        .await
        .unwrap();
    let notes = server.list(&server.alex).await;
    assert_eq!(cards(&notes), [card("Trip", "Passport\nTickets")]);
    assert_eq!(notes[0]["tags"], json!(["travel"]));
    assert_eq!(notes[0]["color"], "blue");
    let (_, labels) = server.api(&server.alex, "GET", "/labels", None).await;
    assert_eq!(labels["labels"], json!(["travel"]));

    // A note made on the laptop, in a folder made there too.
    let ideas = laptop.create_folder(top, "Ideas").await.unwrap();
    laptop
        .create_file(ideas.id, "Garden.md", &b"Tomatoes"[..])
        .await
        .unwrap();
    assert_eq!(
        cards(&server.list(&server.alex).await),
        [
            card("Garden", "Tomatoes"),
            card("Trip", "Passport\nTickets")
        ]
    );
    let (_, folders) = server
        .api(
            &server.alex,
            "GET",
            &format!("/notes?folder={}", ideas.id),
            None,
        )
        .await;
    assert_eq!(
        cards(folders["notes"].as_array().unwrap()),
        [card("Garden", "Tomatoes")]
    );

    // Renamed there, and deleted there.
    laptop.move_item(trip, top, "Holiday.md").await.unwrap();
    assert_eq!(
        cards(&server.list(&server.alex).await),
        [
            card("Garden", "Tomatoes"),
            card("Holiday", "Passport\nTickets")
        ]
    );
    laptop.delete(trip).await.unwrap();
    assert_eq!(
        cards(&server.list(&server.alex).await),
        [card("Garden", "Tomatoes")]
    );
    let (_, trash) = server.api(&server.alex, "GET", "/trash", None).await;
    assert_eq!(trash["notes"][0]["title"], "Holiday");

    // A whole folder deleted takes its notes out of the list.
    laptop.delete(ideas.id).await.unwrap();
    assert!(server.list(&server.alex).await.is_empty());
}

#[tokio::test]
async fn changes_made_while_notes_was_off_show_when_it_starts() {
    let mut server = start().await;
    let alex = &server.alex;
    let mut ids = Vec::new();
    for (title, body) in [
        ("Plants", "Water the fern"),
        ("Recipes", "Soup"),
        ("Old", "Gone"),
    ] {
        let (_, made) = server
            .api(
                alex,
                "POST",
                "/notes",
                Some(json!({ "title": title, "body": body })),
            )
            .await;
        ids.push(made["id"].as_str().unwrap().parse::<ItemId>().unwrap());
    }
    let [plants, recipes, old] = ids[..] else {
        unreachable!()
    };
    // A picture Plants shows.
    let (status, _, added) = server
        .raw(
            alex,
            "POST",
            &format!("/notes/{plants}/images?name=Fern.jpg"),
            b"\xff\xd8\xff\xe0 a fern".to_vec(),
        )
        .await;
    assert!(status.is_success());
    let added: Value = serde_json::from_slice(&added).unwrap();
    let (_, opened) = server
        .api(alex, "GET", &format!("/notes/{plants}"), None)
        .await;
    let body = format!(
        "{}\n{}",
        added["line"].as_str().unwrap(),
        opened["body"].as_str().unwrap()
    );
    server
        .api(
            alex,
            "PUT",
            &format!("/notes/{plants}"),
            Some(json!({ "base": opened["hash"], "body": body })),
        )
        .await;
    assert_eq!(server.list(alex).await.len(), 3);

    // Notes off, as when an admin turns it off or the server stops right
    // after these changes, before Notes saw them.
    server.stop_notes();
    let top = server.notes_folder(&server.alex).await;
    let dav = server.as_person(&server.alex);
    let laptop = server.as_device(&server.alex);
    let item = server.storage.item(recipes).await.unwrap().unwrap();
    laptop
        .write_version(
            recipes,
            hash_of(&item),
            &b"---\narchived: true\n---\nSoup\nBread"[..],
        )
        .await
        .unwrap();
    laptop.move_item(recipes, top, "Cooking.md").await.unwrap();
    dav.write_file(top, "Books.md", &b"Dune"[..]).await.unwrap();
    dav.delete(old).await.unwrap();
    // The picture moved into a folder, which Plants' link should follow.
    let pictures = dav.create_folder(top, "Pictures").await.unwrap();
    let fern = child(&dav, top, added["path"].as_str().unwrap()).await;
    dav.move_item(fern, pictures.id, "Fern.jpg").await.unwrap();

    server.start_notes().await;
    let alex = &server.alex;
    let notes = server.list(alex).await;
    let titles: Vec<&str> = {
        let mut titles: Vec<&str> = notes.iter().map(|n| n["title"].as_str().unwrap()).collect();
        titles.sort();
        titles
    };
    assert_eq!(titles, ["Books", "Cooking", "Plants"]);
    let cooking = notes.iter().find(|n| n["title"] == "Cooking").unwrap();
    assert_eq!(cooking["body"], "Soup\nBread");
    assert_eq!(cooking["archived"], true);
    let (_, opened) = server
        .api(alex, "GET", &format!("/notes/{plants}"), None)
        .await;
    assert_eq!(
        opened["body"], "![](Pictures/Fern.jpg)\nWater the fern",
        "the link follows the picture moved while Notes was off"
    );
    let (_, trash) = server.api(alex, "GET", "/trash", None).await;
    assert_eq!(trash["notes"][0]["title"], "Old");
}
