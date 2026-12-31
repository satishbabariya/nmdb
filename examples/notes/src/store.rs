//! The notes in the database file.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::SystemTime;

use nmdb::{Condition, Config, Key, Migration, Model, Result, Results, Transaction, View};

#[derive(Model)]
pub struct Note {
    #[key]
    pub id: i64,
    #[full_text]
    pub title: String,
    #[full_text]
    pub body: String,
    pub created: SystemTime,
    pub changed: SystemTime,
    pub pinned: bool,
    /// When the note came into the trash
    pub deleted: Option<SystemTime>,
    pub tags: BTreeSet<Key<Tag>>,
    pub links: Vec<Key<Note>>,
    pub attachments: Vec<Attachment>,
    /// What an imported file had in its head, such as the author
    pub details: BTreeMap<String, String>,
}

#[derive(Model)]
pub struct Tag {
    #[key]
    pub name: String,
}

#[derive(Model)]
#[model(embedded)]
pub struct Attachment {
    pub name: String,
    pub data: Vec<u8>,
}

#[derive(Model)]
struct Counter {
    #[key]
    name: String,
    last: i64,
}

/// What a new note has.
#[derive(Default)]
pub struct Draft {
    pub title: String,
    pub body: String,
    pub tags: Vec<String>,
    pub details: BTreeMap<String, String>,
}

/// Which notes to list.
#[derive(Default)]
pub struct Filter<'a> {
    /// Words that the title or the text must have. `word*` is the start of one, `-word` must not be there.
    pub words: &'a str,
    pub tag: Option<&'a str>,
    pub trash: bool,
}

/// How to open the file. Every thread opens it for itself.
pub fn config(path: &Path) -> Config {
    Config::new(path).model::<Note>().model::<Counter>().schema_version(2).migration(migrate)
}

/// Version 1 had the tags as one text, such as "home, garden", and only the time of the last change.
fn migrate(old: &View, new: &mut Migration) -> Result<()> {
    if old.schema_version() < 2 && old.dynamic().classes().iter().any(|class| class == "Note") {
        for note in &old.dynamic().all("Note")? {
            let note = note?;
            let tags = tag_keys(new, note.get::<&str>("tags")?.split(','))?;
            if let Some(mut new) = new.find_mut::<Note>(note.get("id")?)? {
                new.set_created(note.get("changed")?)?.set_tags(&tags)?;
            }
        }
    }
    Ok(())
}

/// The notes of a filter, pinned ones first and then the last changed ones.
pub fn list<'r>(database: &'r View, filter: &Filter) -> Result<Results<'r, Note>> {
    let mut notes = database.query::<Note>();
    notes = notes.filter(|n| if filter.trash { n.deleted.is_some() } else { n.deleted.is_none() });
    if !filter.words.trim().is_empty() {
        notes = notes.filter(|n| n.title.has_words(filter.words) | n.body.has_words(filter.words));
    }
    if let Some(tag) = filter.tag {
        notes = notes.filter(|n| n.tags.any_is(|t| t.name.eq(tag)));
    }
    notes.sort(|n| n.pinned.desc().then(n.changed.desc()).then(n.id.desc())).run()
}

/// The names of the tags that a note has.
pub fn tag_names<'r>(note: &NoteRef<'r>) -> Result<Vec<&'r str>> {
    let mut names = note.tags()?.objects().map(|tag| tag?.name()).collect::<Result<Vec<_>>>()?;
    names.sort();
    Ok(names)
}

/// The notes with a link to this one.
pub fn linked_from<'r>(database: &'r View, note: &NoteRef) -> Result<Results<'r, Note>> {
    database.query::<Note>().filter(|n| n.links.contains(note.key())).sort(|n| n.id.asc()).run()
}

/// The tags that notes have, with the number of notes.
pub fn tags(database: &View) -> Result<Vec<(&str, usize)>> {
    let mut tags = Vec::new();
    for tag in &database.query::<Tag>().sort(|t| t.name.asc()).run()? {
        let name = tag?.name()?;
        let count = list(database, &Filter { tag: Some(name), ..Filter::default() })?.len()?;
        if count > 0 {
            tags.push((name, count));
        }
    }
    Ok(tags)
}

pub fn attachment<'r>(database: &'r View, id: i64, name: &str) -> Result<Option<&'r [u8]>> {
    let Some(note) = database.find::<Note>(id)? else { return Ok(None) };
    for file in note.attachments()?.iter() {
        let file = file?;
        if file.name()? == name {
            return file.data().map(Some);
        }
    }
    Ok(None)
}

/// Adds a note and returns its number.
pub fn add(tx: &mut Transaction, draft: &Draft) -> Result<i64> {
    // A number is not used again after its note is deleted, because someone could still have it open. A file of version 1 has no counter.
    let largest = tx.all::<Note>()?.max(|n| n.id)?.unwrap_or(0);
    let last = tx.find::<Counter>("Note")?.map_or(Ok(0), |counter| counter.last())?;
    let id = largest.max(last) + 1;
    tx.put(&Counter { name: "Note".into(), last: id })?;
    let now = SystemTime::now();
    let tags = tag_keys(tx, draft.tags.iter().map(String::as_str))?;
    tx.insert(&Note {
        id,
        title: draft.title.clone(),
        body: draft.body.clone(),
        created: now,
        changed: now,
        pinned: false,
        deleted: None,
        tags,
        links: Vec::new(),
        attachments: Vec::new(),
        details: draft.details.clone(),
    })?;
    Ok(id)
}

/// Changes a note with `change`. False if there is no such note.
pub fn edit(tx: &mut Transaction, id: i64, change: impl FnOnce(&mut NoteMut) -> Result<()>) -> Result<bool> {
    let Some(mut note) = tx.find_mut::<Note>(id)? else { return Ok(false) };
    change(&mut note)?;
    note.set_changed(SystemTime::now())?;
    Ok(true)
}

/// The tags with these names, which are new ones if there were none.
pub fn tag_keys<'t>(tx: &mut Transaction, names: impl Iterator<Item = &'t str>) -> Result<BTreeSet<Key<Tag>>> {
    names.map(str::trim).filter(|name| !name.is_empty()).map(|name| tx.put(&Tag { name: name.into() })).collect()
}

/// Adds a link from one note to another. False if one of them does not exist.
pub fn link(tx: &mut Transaction, from: i64, to: i64) -> Result<bool> {
    let Some(to) = tx.find::<Note>(to)?.map(|note| note.key()) else { return Ok(false) };
    edit(tx, from, |note| {
        let mut links = note.links_mut()?;
        if links.contains(to)? {
            Ok(())
        } else {
            links.push(to)
        }
    })
}

/// Adds a file. It takes the place of one with the same name.
pub fn attach(tx: &mut Transaction, id: i64, name: &str, data: &[u8]) -> Result<bool> {
    edit(tx, id, |note| {
        let mut files = note.attachments_mut()?;
        let names = files.iter().map(|file| file?.name().map(str::to_owned)).collect::<Result<Vec<_>>>()?;
        match names.iter().position(|known| known == name) {
            Some(index) => files.get_mut(index)?.set_data(data).map(drop),
            None => files.push(&Attachment { name: name.into(), data: data.into() }),
        }
    })
}

/// Deletes what is in the trash, and tags that nothing has any more. Returns how many notes that were.
pub fn empty_trash(tx: &mut Transaction) -> Result<usize> {
    let count = tx.delete_where::<Note, _>(|n| n.deleted.is_some())?;
    tx.delete_where::<Tag, _>(|_| Condition::raw("@links.@count == 0", &[]))?;
    Ok(count)
}
