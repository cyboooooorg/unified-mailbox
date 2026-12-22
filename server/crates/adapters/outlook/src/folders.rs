//! The folder map: which [`Location`] each mail folder of an account is.
//!
//! Graph names the folder of a mail by id only. The map is built from the
//! ids of the well-known folders and a walk of the tree under
//! `msgfolderroot`:
//!
//! - `inbox`, `archive`, `junkemail`, `deleteditems` and `sentitems` are
//!   the matching location; what is under junk, trash or sent takes its
//!   parent's.
//! - `drafts`, `outbox`, `conversationhistory`, `syncissues` and their
//!   subtrees hold no mail of the mailbox: they are excluded.
//! - Any other folder is `Folder(path)`, the display names from the root.
//!   A `/` inside a name becomes `∕` (U+2215), so it stays one level.
//!
//! The walk stops [`MAX_DEPTH`] levels down: a deeper folder is unknown.
//!
//! A move finds its destination by the same names, case ignored
//! ([`FolderCache::ensure`]), and creates the missing levels. It goes only
//! to a folder that is `Folder(path)`, and creates nothing under an excluded
//! folder, junk, trash or sent.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use domain::{AccountId, FolderPath, Location};
use ports::MailProviderError;
use serde_json::{Value, json};

use crate::error::unreadable;
use crate::http::{Api, RequestSpec};

/// How many levels under the root are read.
const MAX_DEPTH: usize = 10;

const ROOT: &str = "msgfolderroot";
const FOLDERS_PAGE_SIZE: &str = "100";

/// What a mail in a folder is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    At(Location),
    /// In a folder whose content is no mail of the mailbox.
    Excluded,
}

/// The well-known folders, by the name Graph knows them by.
fn well_known() -> [(&'static str, Place); 9] {
    [
        ("inbox", Place::At(Location::Inbox)),
        ("archive", Place::At(Location::Archive)),
        ("junkemail", Place::At(Location::Junk)),
        ("deleteditems", Place::At(Location::Trash)),
        ("sentitems", Place::At(Location::Sent)),
        ("drafts", Place::Excluded),
        ("outbox", Place::Excluded),
        ("conversationhistory", Place::Excluded),
        ("syncissues", Place::Excluded),
    ]
}

/// Whether the subfolders of a folder at `place` are at `place` too.
fn covers_subtree(place: &Place) -> bool {
    matches!(
        place,
        Place::Excluded | Place::At(Location::Junk | Location::Trash | Location::Sent)
    )
}

/// A folder found by its path.
#[derive(Clone)]
struct Named {
    id: String,
    /// The display names from the root, as a path writes them.
    names: Vec<String>,
}

/// What two paths naming the same folder have in common.
pub(crate) fn path_key(names: &[String]) -> String {
    names.join("/").to_lowercase()
}

/// The folders of one account, as last read.
#[derive(Clone, Default)]
pub(crate) struct FolderMap {
    places: HashMap<String, Place>,
    /// By [`path_key`], well-known and excluded folders included; of two
    /// folders sharing a path, the first listed.
    paths: HashMap<String, Named>,
}

impl FolderMap {
    pub(crate) fn place(&self, folder_id: &str) -> Option<&Place> {
        self.places.get(folder_id)
    }

    /// The paths of the user's folders, sorted without regard to case.
    pub(crate) fn folders(&self) -> Vec<FolderPath> {
        let mut paths: Vec<FolderPath> = self
            .places
            .values()
            .filter_map(|place| match place {
                Place::At(Location::Folder(path)) => Some(path.clone()),
                _ => None,
            })
            .collect();
        paths.sort_by_cached_key(|path| {
            let path = path.to_path_string();
            (path.to_lowercase(), path)
        });
        paths.dedup();
        paths
    }
}

fn refused(detail: &str) -> MailProviderError {
    MailProviderError::Rejected {
        detail: detail.into(),
    }
}

/// One folder whose subfolders are to be read.
struct Parent {
    id: String,
    /// The names from the root, the folder's own included; none for the
    /// root itself.
    names: Vec<String>,
    /// The place its subfolders take, when they take one from it.
    inherited: Option<Place>,
}

#[derive(Default)]
struct State {
    map: Option<Arc<FolderMap>>,
    /// Ids that a reading made for them did not find.
    unknown: HashSet<String>,
}

/// The folder map of one provider. Its lock is held while the map is read,
/// so that concurrent callers wait for it instead of reading it too.
pub(crate) struct FolderCache {
    api: Api,
    account: AccountId,
    state: tokio::sync::Mutex<State>,
}

impl FolderCache {
    pub(crate) fn new(api: Api, account: AccountId) -> Self {
        Self {
            api,
            account,
            state: tokio::sync::Mutex::default(),
        }
    }

    /// The place of a folder, after one reload when it is unknown.
    /// An id still unknown after a reload is remembered: it triggers no
    /// other one for the provider's life.
    pub(crate) async fn place(&self, folder_id: &str) -> Result<Option<Place>, MailProviderError> {
        let mut state = self.state.lock().await;
        if let Some(map) = &state.map {
            if let Some(place) = map.place(folder_id) {
                return Ok(Some(place.clone()));
            }
            if state.unknown.contains(folder_id) {
                return Ok(None);
            }
        }
        let place = self.load(&mut state).await?.place(folder_id).cloned();
        if place.is_none() {
            state.unknown.insert(folder_id.to_owned());
        }
        Ok(place)
    }

    /// Reads the map again and keeps it.
    pub(crate) async fn reload(&self) -> Result<Arc<FolderMap>, MailProviderError> {
        let mut state = self.state.lock().await;
        self.load(&mut state).await
    }

    /// The id of the folder at `path`, created level by level when missing.
    /// The lock is held throughout, so that two moves do not create the
    /// same folder.
    pub(crate) async fn ensure(&self, path: &FolderPath) -> Result<String, MailProviderError> {
        let levels = path.levels();
        // A deeper folder would not be read back.
        if levels.len() > MAX_DEPTH {
            return Err(refused("outlook_folder_too_deep"));
        }
        let mut state = self.state.lock().await;
        let mut map = match &state.map {
            Some(map) => map.clone(),
            None => self.load(&mut state).await?,
        };
        let mut parent: Option<Named> = None;
        for (depth, level) in levels.iter().enumerate() {
            let key = path_key(&levels[..=depth]);
            let found = match map.paths.get(&key) {
                Some(found) => found.clone(),
                None => {
                    // What would be created there is no folder of the user.
                    if let Some(parent) = &parent
                        && map.place(&parent.id).is_some_and(covers_subtree)
                    {
                        return Err(refused("outlook_folder_reserved"));
                    }
                    match self.create(parent.as_ref(), level).await {
                        Ok(created) => {
                            keep(&mut state, &mut map, key, created.clone());
                            created
                        }
                        // It already exists: created since the map was read.
                        Err(MailProviderError::Rejected { detail })
                            if detail.starts_with("outlook_http_409") =>
                        {
                            map = self.load(&mut state).await?;
                            match map.paths.get(&key) {
                                Some(found) => found.clone(),
                                None => return Err(MailProviderError::Rejected { detail }),
                            }
                        }
                        Err(error) => return Err(error),
                    }
                }
            };
            parent = Some(found);
        }
        // A mail anywhere else would not be read back as being at this path,
        // or at all.
        match parent {
            Some(folder)
                if matches!(map.place(&folder.id), Some(Place::At(Location::Folder(_)))) =>
            {
                Ok(folder.id)
            }
            _ => Err(refused("outlook_folder_reserved")),
        }
    }

    /// Creates the folder `name` under `parent`, under the root without one.
    async fn create(&self, parent: Option<&Named>, name: &str) -> Result<Named, MailProviderError> {
        let parent_id = parent.map_or(ROOT, |folder| folder.id.as_str());
        let request = RequestSpec::post(
            &["me", "mailFolders", parent_id, "childFolders"],
            json!({ "displayName": name }),
        );
        let answer = match self.api.send(self.account, request).await {
            Ok(answer) => answer,
            // The parent is gone. It must not surface as `NotFound`: the
            // caller would take the mail for gone.
            Err(error) if is_gone(&error) => return Err(refused("outlook_folder_unknown")),
            Err(error) => return Err(error),
        };
        let id = answer["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(unreadable)?;
        let mut names = parent.map_or_else(Vec::new, |folder| folder.names.clone());
        names.push(name.to_owned());
        Ok(Named {
            id: id.to_owned(),
            names,
        })
    }

    async fn load(&self, state: &mut State) -> Result<Arc<FolderMap>, MailProviderError> {
        let map = Arc::new(self.read().await?);
        state.map = Some(map.clone());
        Ok(map)
    }

    /// The id of a well-known folder, `None` when the mailbox has none.
    async fn well_known_id(&self, name: &str) -> Result<Option<String>, MailProviderError> {
        let mut request = RequestSpec::get(&["me", "mailFolders", name]);
        request.query.push(("$select".into(), "id".into()));
        match self.api.send(self.account, request).await {
            Ok(folder) => match folder["id"].as_str() {
                Some(id) => Ok(Some(id.to_owned())),
                None => Err(unreadable()),
            },
            Err(error) if is_gone(&error) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The subfolders of `parent`, hidden ones included.
    async fn children(&self, parent: &Parent) -> Result<Vec<Value>, MailProviderError> {
        let mut request = RequestSpec::get(&["me", "mailFolders", &parent.id, "childFolders"]);
        request.query = vec![
            ("includeHiddenFolders".into(), "true".into()),
            ("$select".into(), "id,displayName,childFolderCount".into()),
            ("$top".into(), FOLDERS_PAGE_SIZE.into()),
        ];
        let mut children = Vec::new();
        let read = self
            .api
            .each_item(self.account, request, usize::MAX, |child| {
                children.push(child.clone());
            })
            .await;
        match read {
            Ok(_) => Ok(children),
            // Deleted since its parent was read. It must not surface as
            // `NotFound`: the caller would take a mail for gone.
            Err(error) if is_gone(&error) && !parent.names.is_empty() => Ok(Vec::new()),
            Err(MailProviderError::NotFound) => Err(unreadable()),
            Err(error) => Err(error),
        }
    }

    async fn read(&self) -> Result<FolderMap, MailProviderError> {
        let mut known: HashMap<String, Place> = HashMap::new();
        for (name, place) in well_known() {
            if let Some(id) = self.well_known_id(name).await? {
                known.insert(id, place);
            }
        }

        let mut map = FolderMap::default();
        // Breadth first: of two folders sharing a path, the one under the
        // folder listed first is met first, as their parents are.
        let mut parents = VecDeque::from([Parent {
            id: ROOT.into(),
            names: Vec::new(),
            inherited: None,
        }]);
        // A folder is read once, whatever Graph lists under it.
        let mut listed: HashSet<String> = HashSet::new();
        while let Some(parent) = parents.pop_front() {
            for child in self.children(&parent).await? {
                let (Some(id), Some(name)) = (child["id"].as_str(), child["displayName"].as_str())
                else {
                    return Err(unreadable());
                };
                if !listed.insert(id.to_owned()) {
                    continue;
                }
                let mut names = parent.names.clone();
                names.push(name.replace('/', "\u{2215}"));
                let place = match (&parent.inherited, known.get(id)) {
                    (Some(inherited), _) => Some(inherited.clone()),
                    (None, Some(own)) => Some(own.clone()),
                    // A name that is blank gives no path: the folder stays
                    // unknown.
                    (None, None) => FolderPath::parse(&names.join("/"))
                        .ok()
                        .map(|path| Place::At(Location::Folder(path))),
                };
                // Named as a path writes it; a blank name gives none.
                if let Ok(path) = FolderPath::parse(&names.join("/")) {
                    let names = path.levels().to_vec();
                    map.paths.entry(path_key(&names)).or_insert_with(|| Named {
                        id: id.to_owned(),
                        names,
                    });
                }
                let inherited = place.as_ref().filter(|p| covers_subtree(p)).cloned();
                if let Some(place) = place {
                    map.places.insert(id.to_owned(), place);
                }
                if child["childFolderCount"].as_u64() != Some(0) && names.len() < MAX_DEPTH {
                    parents.push_back(Parent {
                        id: id.to_owned(),
                        names,
                        inherited,
                    });
                }
            }
        }
        // A well-known folder the walk did not meet keeps its place.
        for (id, place) in known {
            map.places.entry(id).or_insert(place);
        }
        Ok(map)
    }
}

/// Adds a folder just created to the map of `state` and to `map`.
fn keep(state: &mut State, map: &mut Arc<FolderMap>, key: String, folder: Named) {
    let updated = Arc::make_mut(map);
    if let Ok(path) = FolderPath::parse(&folder.names.join("/")) {
        updated
            .places
            .insert(folder.id.clone(), Place::At(Location::Folder(path)));
    }
    updated.paths.insert(key, folder);
    state.map = Some(map.clone());
}

/// Whether a folder call says the folder does not exist: Graph answers 404
/// with one of three codes.
fn is_gone(error: &MailProviderError) -> bool {
    match error {
        MailProviderError::NotFound => true,
        MailProviderError::Rejected { detail } => matches!(
            detail.as_str(),
            "outlook_http_404_ErrorFolderNotFound" | "outlook_http_404_ErrorToFolderNotFound"
        ),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use application::testing::{FixedClock, RecordingSink};
    use ports::Secret;
    use serde_json::json;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::StoredCredentials;
    use crate::http::tests::{config, now};

    fn answer(body: Value) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(body)
    }

    async fn cache(server: &MockServer) -> FolderCache {
        Mock::given(method("POST"))
            .and(path("/v1.0/token"))
            .respond_with(answer(
                json!({"access_token": "at-test", "expires_in": 3600}),
            ))
            .mount(server)
            .await;
        let api = Api::new(config(server), Arc::new(FixedClock::new(now()))).unwrap();
        let account = AccountId::new(1);
        let credentials = StoredCredentials {
            refresh_token: Secret::new("rt-test-not-real".into()),
            scope: "Mail.ReadWrite".into(),
        }
        .to_provider();
        api.adopt(account, credentials, Arc::new(RecordingSink::new()))
            .await
            .unwrap();
        FolderCache::new(api, account)
    }

    fn folder(id: &str, name: &str, children: u32) -> Value {
        json!({"id": id, "displayName": name, "childFolderCount": children})
    }

    /// The well-known folder `name` has the id `id-<name>`; one left
    /// unmounted answers 404.
    async fn mount_well_known(server: &MockServer, names: &[&str]) {
        for name in names {
            Mock::given(method("GET"))
                .and(path(format!("/v1.0/me/mailFolders/{name}")))
                .and(query_param("$select", "id"))
                .respond_with(answer(json!({"id": format!("id-{name}")})))
                .mount(server)
                .await;
        }
    }

    fn children_path(parent: &str) -> String {
        format!("/v1.0/me/mailFolders/{parent}/childFolders")
    }

    async fn mount_children(server: &MockServer, parent: &str, folders: Vec<Value>) {
        Mock::given(method("GET"))
            .and(path(children_path(parent)))
            .and(query_param("includeHiddenFolders", "true"))
            .and(query_param("$select", "id,displayName,childFolderCount"))
            .and(query_param("$top", "100"))
            .respond_with(answer(json!({"value": folders})))
            .mount(server)
            .await;
    }

    async fn calls(server: &MockServer, wanted: &str) -> usize {
        let requests = server.received_requests().await.unwrap();
        requests.iter().filter(|r| r.url.path() == wanted).count()
    }

    fn at(location: Location) -> Option<Place> {
        Some(Place::At(location))
    }

    fn in_folder(path: &str) -> Option<Place> {
        at(Location::Folder(FolderPath::parse(path).unwrap()))
    }

    fn paths(map: &FolderMap) -> Vec<String> {
        map.folders()
            .iter()
            .map(FolderPath::to_path_string)
            .collect()
    }

    const WELL_KNOWN: [&str; 9] = [
        "inbox",
        "archive",
        "junkemail",
        "deleteditems",
        "sentitems",
        "drafts",
        "outbox",
        "conversationhistory",
        "syncissues",
    ];

    /// Every well-known folder under the root, each with one subfolder
    /// `sub-<name>`.
    async fn mount_mailbox(server: &MockServer) {
        mount_well_known(server, &WELL_KNOWN).await;
        let root = WELL_KNOWN
            .iter()
            .map(|name| folder(&format!("id-{name}"), name, 1))
            .collect();
        mount_children(server, "msgfolderroot", root).await;
        for name in WELL_KNOWN {
            let sub = folder(&format!("sub-{name}"), "Projets", 0);
            mount_children(server, &format!("id-{name}"), vec![sub]).await;
        }
    }

    #[tokio::test]
    async fn well_known_folders_have_their_location() {
        let server = MockServer::start().await;
        mount_mailbox(&server).await;

        let map = cache(&server).await.reload().await.unwrap();

        for (name, location) in [
            ("inbox", Location::Inbox),
            ("archive", Location::Archive),
            ("junkemail", Location::Junk),
            ("deleteditems", Location::Trash),
            ("sentitems", Location::Sent),
        ] {
            assert_eq!(map.place(&format!("id-{name}")).cloned(), at(location));
        }
    }

    #[tokio::test]
    async fn subfolders_of_junk_trash_and_sent_take_the_parent_location() {
        let server = MockServer::start().await;
        mount_mailbox(&server).await;

        let map = cache(&server).await.reload().await.unwrap();

        for (name, location) in [
            ("junkemail", Location::Junk),
            ("deleteditems", Location::Trash),
            ("sentitems", Location::Sent),
        ] {
            assert_eq!(map.place(&format!("sub-{name}")).cloned(), at(location));
        }
        assert_eq!(paths(&map), ["archive/Projets", "inbox/Projets"]);
    }

    #[tokio::test]
    async fn a_subfolder_of_the_inbox_is_a_folder() {
        let server = MockServer::start().await;
        mount_well_known(&server, &["inbox"]).await;
        let inbox = folder("id-inbox", "Boîte de réception", 1);
        mount_children(&server, "msgfolderroot", vec![inbox]).await;
        mount_children(&server, "id-inbox", vec![folder("f1", "Projets", 0)]).await;

        let map = cache(&server).await.reload().await.unwrap();

        assert_eq!(
            map.place("f1").cloned(),
            in_folder("Boîte de réception/Projets")
        );
    }

    #[tokio::test]
    async fn excluded_folders_exclude_their_subtree() {
        let server = MockServer::start().await;
        mount_mailbox(&server).await;

        let map = cache(&server).await.reload().await.unwrap();

        for name in ["drafts", "outbox", "conversationhistory", "syncissues"] {
            for id in [format!("id-{name}"), format!("sub-{name}")] {
                assert_eq!(map.place(&id), Some(&Place::Excluded), "{id}");
            }
        }
    }

    #[tokio::test]
    async fn a_well_known_folder_outside_the_tree_keeps_its_place() {
        let server = MockServer::start().await;
        mount_well_known(&server, &["syncissues"]).await;
        mount_children(&server, "msgfolderroot", Vec::new()).await;

        let map = cache(&server).await.reload().await.unwrap();

        assert_eq!(map.place("id-syncissues"), Some(&Place::Excluded));
    }

    #[tokio::test]
    async fn a_missing_well_known_folder_is_skipped() {
        for code in [
            "ErrorItemNotFound",
            "ErrorFolderNotFound",
            "ErrorToFolderNotFound",
        ] {
            let server = MockServer::start().await;
            mount_well_known(&server, &["inbox"]).await;
            Mock::given(method("GET"))
                .and(path("/v1.0/me/mailFolders/archive"))
                .respond_with(
                    ResponseTemplate::new(404).set_body_json(json!({"error": {"code": code}})),
                )
                .expect(1)
                .mount(&server)
                .await;
            let inbox = folder("id-inbox", "Inbox", 0);
            mount_children(&server, "msgfolderroot", vec![inbox]).await;

            let map = cache(&server).await.reload().await.unwrap();

            assert_eq!(
                map.place("id-inbox").cloned(),
                at(Location::Inbox),
                "{code}"
            );
        }
    }

    #[tokio::test]
    async fn a_refused_well_known_folder_fails() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me/mailFolders/inbox"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;

        let result = cache(&server).await.reload().await;

        assert_eq!(
            result.err(),
            Some(MailProviderError::Rejected {
                detail: "outlook_http_403".into()
            })
        );
    }

    #[tokio::test]
    async fn a_folder_deleted_during_the_walk_is_skipped() {
        for code in [
            "ErrorItemNotFound",
            "ErrorFolderNotFound",
            "ErrorToFolderNotFound",
        ] {
            let server = MockServer::start().await;
            let root = vec![folder("f1", "Gone", 1), folder("f2", "Kept", 0)];
            mount_children(&server, "msgfolderroot", root).await;
            Mock::given(method("GET"))
                .and(path(children_path("f1")))
                .respond_with(
                    ResponseTemplate::new(404).set_body_json(json!({"error": {"code": code}})),
                )
                .mount(&server)
                .await;

            let map = cache(&server).await.reload().await.unwrap();

            assert_eq!(paths(&map), ["Gone", "Kept"], "{code}");
        }
    }

    #[tokio::test]
    async fn a_missing_root_is_not_a_missing_mail() {
        let server = MockServer::start().await;

        let result = cache(&server).await.reload().await;

        assert_eq!(result.err(), Some(unreadable()));
    }

    #[tokio::test]
    async fn slash_in_a_name_is_replaced() {
        let server = MockServer::start().await;
        let root = vec![folder("f1", "2025/2026", 0)];
        mount_children(&server, "msgfolderroot", root).await;

        let map = cache(&server).await.reload().await.unwrap();

        let folders = map.folders();
        assert_eq!(folders.len(), 1);
        assert_eq!(folders[0].levels(), ["2025\u{2215}2026"]);
    }

    #[tokio::test]
    async fn a_blank_name_leaves_the_folder_unknown() {
        let server = MockServer::start().await;
        let root = vec![folder("f1", " ", 0), folder("f2", "Kept", 0)];
        mount_children(&server, "msgfolderroot", root).await;

        let map = cache(&server).await.reload().await.unwrap();

        assert_eq!(map.place("f1"), None);
        assert_eq!(paths(&map), ["Kept"]);
    }

    #[tokio::test]
    async fn children_are_paged_and_leaves_are_not_listed() {
        let server = MockServer::start().await;
        let next = format!("{}{}?$skip=1", server.uri(), children_path("msgfolderroot"));
        Mock::given(method("GET"))
            .and(query_param("$skip", "1"))
            .respond_with(answer(json!({"value": [folder("f2", "Second", 0)]})))
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(children_path("msgfolderroot")))
            .respond_with(answer(json!({
                "value": [folder("f1", "First", 0)],
                "@odata.nextLink": next,
            })))
            .mount(&server)
            .await;

        let map = cache(&server).await.reload().await.unwrap();

        assert_eq!(paths(&map), ["First", "Second"]);
        assert_eq!(calls(&server, &children_path("f1")).await, 0);
        assert_eq!(calls(&server, &children_path("f2")).await, 0);
    }

    #[tokio::test]
    async fn the_walk_stops_at_depth_ten() {
        let server = MockServer::start().await;
        let mut parent = "msgfolderroot".to_owned();
        for depth in 1..=11 {
            let id = format!("f{depth}");
            mount_children(&server, &parent, vec![folder(&id, &id, 1)]).await;
            parent = id;
        }

        let map = cache(&server).await.reload().await.unwrap();

        assert_eq!(
            map.place("f10").cloned(),
            in_folder("f1/f2/f3/f4/f5/f6/f7/f8/f9/f10")
        );
        assert_eq!(map.place("f11"), None);
        assert_eq!(calls(&server, &children_path("f10")).await, 0);
    }

    #[tokio::test]
    async fn a_folder_listed_under_itself_is_read_once() {
        let server = MockServer::start().await;
        mount_children(&server, "msgfolderroot", vec![folder("f1", "A", 1)]).await;
        mount_children(&server, "f1", vec![folder("f1", "A", 1)]).await;

        let map = cache(&server).await.reload().await.unwrap();

        assert_eq!(paths(&map), ["A"]);
        assert_eq!(calls(&server, &children_path("f1")).await, 1);
    }

    #[tokio::test]
    async fn two_folders_with_one_path_are_listed_once() {
        let server = MockServer::start().await;
        let root = vec![folder("f1", "A", 0), folder("f2", "A", 0)];
        mount_children(&server, "msgfolderroot", root).await;

        let map = cache(&server).await.reload().await.unwrap();

        assert_eq!(paths(&map), ["A"]);
        for id in ["f1", "f2"] {
            assert_eq!(map.place(id).cloned(), in_folder("A"), "{id}");
        }
    }

    #[tokio::test]
    async fn a_folder_without_an_id_or_a_name_is_unreadable() {
        for child in [
            json!({"displayName": "A", "childFolderCount": 0}),
            json!({"id": "f1", "childFolderCount": 0}),
        ] {
            let server = MockServer::start().await;
            mount_children(&server, "msgfolderroot", vec![child.clone()]).await;

            let result = cache(&server).await.reload().await;

            assert_eq!(result.err(), Some(unreadable()), "{child}");
        }
    }

    #[tokio::test]
    async fn a_well_known_folder_without_an_id_is_unreadable() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1.0/me/mailFolders/inbox"))
            .respond_with(answer(json!({})))
            .mount(&server)
            .await;
        mount_children(&server, "msgfolderroot", Vec::new()).await;

        let result = cache(&server).await.reload().await;

        assert_eq!(result.err(), Some(unreadable()));
    }

    #[tokio::test]
    async fn an_unknown_folder_reloads_once() {
        let server = MockServer::start().await;
        mount_children(&server, "msgfolderroot", vec![folder("f1", "A", 0)]).await;
        let cache = cache(&server).await;
        let root = children_path("msgfolderroot");
        cache.reload().await.unwrap();

        assert_eq!(cache.place("f1").await, Ok(in_folder("A")));
        assert_eq!(calls(&server, &root).await, 1);
        assert_eq!(cache.place("gone").await, Ok(None));
        assert_eq!(cache.place("gone").await, Ok(None));
        assert_eq!(calls(&server, &root).await, 2);
    }

    #[tokio::test]
    async fn the_first_reading_is_not_repeated_for_an_unknown_folder() {
        let server = MockServer::start().await;
        mount_children(&server, "msgfolderroot", Vec::new()).await;
        let cache = cache(&server).await;

        assert_eq!(cache.place("gone").await, Ok(None));
        assert_eq!(cache.place("gone").await, Ok(None));

        assert_eq!(calls(&server, &children_path("msgfolderroot")).await, 1);
    }

    #[tokio::test]
    async fn a_folder_created_since_the_reading_is_found() {
        let server = MockServer::start().await;
        let root = children_path("msgfolderroot");
        Mock::given(method("GET"))
            .and(path(root.clone()))
            .respond_with(answer(json!({"value": []})))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        mount_children(&server, "msgfolderroot", vec![folder("f1", "New", 0)]).await;
        let cache = cache(&server).await;
        cache.reload().await.unwrap();

        assert_eq!(cache.place("f1").await, Ok(in_folder("New")));
        assert_eq!(calls(&server, &root).await, 2);
    }

    #[tokio::test]
    async fn a_created_folder_is_known_without_another_reading() {
        let server = MockServer::start().await;
        let root = children_path("msgfolderroot");
        mount_children(&server, "msgfolderroot", vec![folder("f1", "A", 0)]).await;
        Mock::given(method("POST"))
            .and(path(children_path("f1")))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": "f2"})))
            .mount(&server)
            .await;
        let cache = cache(&server).await;

        let id = cache.ensure(&FolderPath::parse("a/New").unwrap()).await;

        assert_eq!(id, Ok("f2".to_owned()));
        // Under the parent's own name, not the one asked.
        assert_eq!(cache.place("f2").await, Ok(in_folder("A/New")));
        assert_eq!(calls(&server, &root).await, 1);
    }
}
