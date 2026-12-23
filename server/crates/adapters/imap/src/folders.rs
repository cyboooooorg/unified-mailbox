//! Which folder of the server is which place of the mailbox.

use base64::Engine;
use base64::alphabet::IMAP_MUTF7;
use base64::engine::{GeneralPurpose, general_purpose::NO_PAD};
use domain::{FolderPath, Location};

use crate::tags;

/// A role a server gives a folder, by a `SPECIAL-USE` attribute or by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    Archive,
    Junk,
    Sent,
    Trash,
    Drafts,
    /// A view on mail that sits elsewhere (`\All`, `\Flagged`,
    /// `\Important`).
    Virtual,
}

/// A folder as `LIST` gives it.
#[derive(Clone, Debug)]
pub(crate) struct RawFolder {
    /// The name to send back to the server, encoded as it came.
    pub name: String,
    pub delimiter: Option<char>,
    pub selectable: bool,
    pub role: Option<Role>,
}

/// What a folder holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    At(Location),
    /// On Bridge, a label of the tool: the mails it holds sit elsewhere.
    ToolLabel(tags::ToolTag),
    /// Drafts, views, other labels: not part of the mailbox.
    Excluded,
}

/// The folders of a mailbox, with what making another one needs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Folders {
    /// Those that can be opened, with their places: the inbox first, then by
    /// name.
    open: Vec<(String, Place)>,
    /// Every folder by its levels, those that cannot be opened included.
    names: Vec<(Vec<String>, String)>,
    /// The levels of the folders that have a role themselves.
    roles: Vec<(Vec<String>, Role)>,
    delimiter: Option<char>,
    /// Where the server puts the top-level folders: `INBOX/`, or nothing.
    prefix: String,
    bridge: bool,
}

/// The name of one of the tool's labels on Bridge. Only [`Folders`] makes
/// one, from a folder it placed as such: a mail is expunged from nothing
/// else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ToolLabel(String);

impl ToolLabel {
    pub(crate) fn name(&self) -> &str {
        &self.0
    }
}

/// Names servers and clients give to these folders, lowercase. Used only
/// for a role no attribute gives.
const NAMES: &[(Role, &[&str])] = &[
    (Role::Archive, &["archive", "archives"]),
    (
        Role::Junk,
        &[
            "junk",
            "junk email",
            "junk e-mail",
            "spam",
            "bulk mail",
            "indésirables",
            "courrier indésirable",
        ],
    ),
    (
        Role::Sent,
        &[
            "sent",
            "sent items",
            "sent mail",
            "sent messages",
            "envoyés",
            "messages envoyés",
            "éléments envoyés",
        ],
    ),
    (
        Role::Trash,
        &[
            "trash",
            "deleted",
            "deleted items",
            "deleted messages",
            "corbeille",
            "éléments supprimés",
        ],
    ),
    (Role::Drafts, &["drafts", "draft", "brouillons"]),
];

impl Folders {
    pub(crate) fn new(raw: Vec<RawFolder>, bridge: bool) -> Self {
        let mut folders: Vec<(RawFolder, Vec<String>)> = raw
            .into_iter()
            .map(|folder| {
                let levels = levels(&folder);
                (folder, levels)
            })
            .collect();
        // Bridge lists its folders in another order each time.
        folders.sort_by(|(a, x), (b, y)| (!is_inbox(x), &a.name).cmp(&(!is_inbox(y), &b.name)));
        let delimiter = folders.iter().find_map(|(folder, _)| folder.delimiter);
        let prefix = drop_inbox_prefix(&mut folders).unwrap_or_default();
        let names = folders
            .iter()
            .map(|(folder, levels)| (levels.clone(), folder.name.clone()))
            .collect();
        if !bridge {
            roles_by_name(&mut folders);
        }
        let roles: Vec<(Vec<String>, Role)> = folders
            .iter()
            .filter_map(|(folder, levels)| Some((levels.clone(), folder.role?)))
            .collect();
        let open = folders
            .into_iter()
            .filter(|(folder, _)| folder.selectable)
            .map(|(folder, levels)| {
                let place = place(&levels, &roles, bridge);
                (folder.name, place)
            })
            .collect();
        Self {
            open,
            names,
            roles,
            delimiter,
            prefix,
            bridge,
        }
    }

    /// Whether a list is Bridge's: it always holds these two roots. Bridge
    /// also says its name in its greeting, but with `STARTTLS` that comes
    /// in clear, where anyone on the way could write it.
    pub(crate) fn are_of_bridge(raw: &[RawFolder]) -> bool {
        ["Folders", "Labels"]
            .iter()
            .all(|root| raw.iter().any(|f| f.name == *root && !f.selectable))
    }

    /// The place of the folder the server calls `name`.
    pub(crate) fn place(&self, name: &str) -> Option<&Place> {
        self.open.iter().find(|(n, _)| n == name).map(|(_, p)| p)
    }

    /// Every folder at `location`, the subfolders of junk, trash and sent
    /// included.
    pub(crate) fn all_at<'a>(&'a self, location: &'a Location) -> impl Iterator<Item = &'a str> {
        self.mailbox()
            .filter(move |(_, at)| *at == location)
            .map(|(name, _)| name)
    }

    /// Every folder whose mails are part of the mailbox.
    pub(crate) fn mailbox(&self) -> impl Iterator<Item = (&str, &Location)> {
        self.open.iter().filter_map(|(name, place)| match place {
            Place::At(location) => Some((name.as_str(), location)),
            _ => None,
        })
    }

    pub(crate) fn tool_labels(&self) -> impl Iterator<Item = (ToolLabel, &tags::ToolTag)> {
        self.open.iter().filter_map(|(name, place)| match place {
            Place::ToolLabel(tag) if self.bridge => Some((ToolLabel(name.clone()), tag)),
            _ => None,
        })
    }

    /// The folder a mail moved to `location` goes in: never a subfolder of
    /// junk or trash.
    pub(crate) fn target(&self, location: &Location) -> Option<&str> {
        let has_role = |name: &str| {
            let levels = self.names.iter().find(|(_, n)| n == name).map(|(l, _)| l);
            self.roles.iter().any(|(at, _)| Some(at) == levels)
        };
        let mut there = self.mailbox().filter(|(_, at)| *at == location);
        there.find_map(|(name, _)| {
            let fits = match location {
                Location::Inbox | Location::Folder(_) => true,
                Location::Archive | Location::Junk | Location::Trash | Location::Sent => {
                    has_role(name)
                }
            };
            fits.then_some(name)
        })
    }

    /// The folders to make, in order, for `location` to have one, as the
    /// server is to call them. `None` when the tool does not make it, or
    /// cannot name it.
    pub(crate) fn missing(&self, location: &Location) -> Option<Vec<String>> {
        match location {
            // Two folders with such a name: neither is the archive, and a
            // third would not be either.
            Location::Archive if !self.bridge => {
                let (_, names) = &NAMES[0];
                let taken = self.names.iter().any(|(levels, _)| {
                    matches!(levels.as_slice(), [name] if names.contains(&name.to_lowercase().as_str()))
                });
                (!taken).then(|| self.under(&["Archive".to_owned()]))?
            }
            Location::Folder(path) if self.bridge => {
                let root = std::iter::once("Folders".to_owned());
                self.under(
                    &root
                        .chain(path.levels().iter().cloned())
                        .collect::<Vec<_>>(),
                )
            }
            Location::Folder(path) => self.under(path.levels()),
            _ => None,
        }
    }

    /// The label for `tag` on Bridge.
    pub(crate) fn label(&self, tag: &tags::ToolTag) -> Option<ToolLabel> {
        self.tool_labels()
            .find(|(_, held)| held.is(tag))
            .map(|(label, _)| label)
    }

    /// The label to make for `tag` on Bridge.
    pub(crate) fn missing_label(&self, tag: &tags::ToolTag) -> Option<Vec<String>> {
        self.under(&["Labels".to_owned(), tags::label_of(tag)])
    }

    /// The names of the folders missing on the way to `levels`.
    fn under(&self, levels: &[String]) -> Option<Vec<String>> {
        let known = |upto: usize| self.names.iter().find(|(l, _)| l == &levels[..upto]);
        let (from, mut name) = (1..=levels.len())
            .rev()
            .find_map(|upto| Some((upto, known(upto)?.1.clone())))
            .unwrap_or_default();
        let mut made = Vec::new();
        for level in &levels[from..] {
            let encoded = encode_utf7(level);
            if self.delimiter.is_some_and(|d| encoded.contains(d)) {
                return None;
            }
            name = match (name.is_empty(), self.delimiter) {
                (true, _) => format!("{}{encoded}", self.prefix),
                (false, Some(delimiter)) => format!("{name}{delimiter}{encoded}"),
                (false, None) => return None,
            };
            made.push(name.clone());
        }
        Some(made)
    }
}

/// The decoded levels of a folder's name; a `/` inside one becomes `∕`.
fn levels(folder: &RawFolder) -> Vec<String> {
    let split: Vec<&str> = match folder.delimiter {
        Some(delimiter) => folder.name.split(delimiter).collect(),
        None => vec![&folder.name],
    };
    split
        .into_iter()
        .map(|level| decode_utf7(level).replace('/', "∕"))
        .collect()
}

fn is_inbox(levels: &[String]) -> bool {
    matches!(levels, [only] if only.eq_ignore_ascii_case("inbox"))
}

/// Some servers put every folder under `INBOX`: that prefix says nothing.
/// Gives it back as the server writes it.
fn drop_inbox_prefix(folders: &mut [(RawFolder, Vec<String>)]) -> Option<String> {
    let under = |levels: &[String]| levels.len() > 1 && levels[0].eq_ignore_ascii_case("inbox");
    let mut others = folders.iter().filter(|(_, l)| !is_inbox(l)).peekable();
    let (first, _) = others.peek()?;
    let prefix = first
        .name
        .split_inclusive(first.delimiter?)
        .next()?
        .to_owned();
    if !others.all(|(_, l)| under(l)) {
        return None;
    }
    for (_, levels) in folders.iter_mut().filter(|(_, l)| !is_inbox(l)) {
        levels.remove(0);
    }
    Some(prefix)
}

/// Gives a role by name to a top-level folder, when no attribute gave the
/// role and exactly one folder has such a name.
fn roles_by_name(folders: &mut [(RawFolder, Vec<String>)]) {
    for (role, names) in NAMES {
        if folders.iter().any(|(f, _)| f.role == Some(*role)) {
            continue;
        }
        let mut matching = folders.iter_mut().filter(|(folder, levels)| {
            folder.role.is_none()
                && matches!(levels.as_slice(), [name] if names.contains(&name.to_lowercase().as_str()))
        });
        if let (Some((folder, _)), None) = (matching.next(), matching.next()) {
            folder.role = Some(*role);
        }
    }
}

fn place(levels: &[String], roles: &[(Vec<String>, Role)], bridge: bool) -> Place {
    if is_inbox(levels) {
        return Place::At(Location::Inbox);
    }
    // The closest folder above, or the folder itself, that has a role.
    let role = roles
        .iter()
        .filter(|(at, _)| levels.starts_with(at))
        .max_by_key(|(at, _)| at.len());
    if let Some((at, role)) = role {
        match role {
            Role::Junk => return Place::At(Location::Junk),
            Role::Sent => return Place::At(Location::Sent),
            Role::Trash => return Place::At(Location::Trash),
            Role::Drafts | Role::Virtual => return Place::Excluded,
            Role::Archive if at.len() == levels.len() => return Place::At(Location::Archive),
            Role::Archive => {}
        }
    }
    let levels = match (bridge, levels) {
        (true, [root, name]) if root == "Labels" => {
            return tags::from_label(name).map_or(Place::Excluded, Place::ToolLabel);
        }
        (true, [root, rest @ ..]) if root == "Folders" => rest,
        // Bridge shows nothing of the user's elsewhere.
        (true, _) => return Place::Excluded,
        (false, levels) => levels,
    };
    FolderPath::parse(&levels.join("/"))
        .map_or(Place::Excluded, |path| Place::At(Location::Folder(path)))
}

const MUTF7: GeneralPurpose = GeneralPurpose::new(&IMAP_MUTF7, NO_PAD);

/// Decodes IMAP's modified UTF-7 (RFC 3501, section 5.1.3). A sequence
/// that does not decode is kept as it is.
fn decode_utf7(name: &str) -> String {
    let mut out = String::new();
    let mut rest = name;
    while let Some((before, after)) = rest.split_once('&') {
        out.push_str(before);
        let Some((encoded, tail)) = after.split_once('-') else {
            out.push('&');
            rest = after;
            continue;
        };
        if encoded.is_empty() {
            out.push('&');
        } else {
            match decode_run(encoded) {
                Some(text) => out.push_str(&text),
                None => {
                    out.push('&');
                    out.push_str(encoded);
                    out.push('-');
                }
            }
        }
        rest = tail;
    }
    out.push_str(rest);
    out
}

/// Writes a level in modified UTF-7.
fn encode_utf7(level: &str) -> String {
    let mut out = String::new();
    let mut run: Vec<u8> = Vec::new();
    let flush = |run: &mut Vec<u8>, out: &mut String| {
        if !run.is_empty() {
            *out += &format!("&{}-", MUTF7.encode(&*run));
            run.clear();
        }
    };
    for char in level.chars() {
        if matches!(char, ' '..='~') {
            flush(&mut run, &mut out);
            out.push(char);
            if char == '&' {
                out.push('-');
            }
        } else {
            let mut units = [0; 2];
            let units = char.encode_utf16(&mut units);
            run.extend(units.iter().flat_map(|unit| unit.to_be_bytes()));
        }
    }
    flush(&mut run, &mut out);
    out
}

fn decode_run(encoded: &str) -> Option<String> {
    let bytes = MUTF7.decode(encoded).ok()?;
    if bytes.len() % 2 != 0 {
        return None;
    }
    let units: Vec<u16> = bytes
        .chunks(2)
        .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
        .collect();
    String::from_utf16(&units).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(name: &str, delimiter: char, role: Option<Role>) -> RawFolder {
        RawFolder {
            name: name.into(),
            delimiter: Some(delimiter),
            selectable: true,
            role,
        }
    }

    fn named(names: &[&str], delimiter: char) -> Folders {
        Folders::new(
            names.iter().map(|n| raw(n, delimiter, None)).collect(),
            false,
        )
    }

    fn folder(path: &str) -> Place {
        Place::At(Location::Folder(FolderPath::parse(path).unwrap()))
    }

    #[test]
    fn a_closed_trash_does_not_send_mails_to_its_subfolder() {
        let mut closed = raw("Trash", '/', Some(Role::Trash));
        closed.selectable = false;
        let old = raw("Trash/Old", '/', None);
        let folders = Folders::new(vec![raw("INBOX", '/', None), closed, old], false);
        assert_eq!(folders.all_at(&Location::Trash).count(), 1);
        assert_eq!(folders.target(&Location::Trash), None);
    }

    #[test]
    fn a_name_encoded_reads_back() {
        for (name, encoded) in [
            ("Clients", "Clients"),
            ("R&D", "R&-D"),
            ("Été", "&AMk-t&AOk-"),
            ("a\r\nb", "a&AA0ACg-b"),
            ("日本語", "&ZeVnLIqe-"),
            ("😀 ok", "&2D3eAA- ok"),
        ] {
            assert_eq!(encode_utf7(name), encoded);
            assert_eq!(decode_utf7(encoded), name);
        }
    }

    #[test]
    fn only_what_is_missing_is_made() {
        let at = |path: &str| Location::Folder(FolderPath::parse(path).unwrap());
        let made = |names: &[&str]| Some(names.iter().map(|n| (*n).to_owned()).collect());

        let dotted = named(&["INBOX", "INBOX.Trash", "INBOX.A"], '.');
        assert_eq!(dotted.missing(&at("A/B")), made(&["INBOX.A.B"]));
        assert_eq!(dotted.missing(&at("C")), made(&["INBOX.C"]));
        assert_eq!(dotted.missing(&Location::Archive), made(&["INBOX.Archive"]));
        // The server would read two levels.
        assert_eq!(dotted.missing(&at("v1.2")), None);
        for never in [Location::Junk, Location::Trash, Location::Sent] {
            assert_eq!(dotted.missing(&never), None);
        }

        let mut closed = raw("A", '/', None);
        closed.selectable = false;
        let folders = Folders::new(vec![raw("INBOX", '/', None), closed], false);
        assert_eq!(folders.missing(&at("A/B/C")), made(&["A/B", "A/B/C"]));

        let mut flat = raw("INBOX", '/', None);
        flat.delimiter = None;
        let flat = Folders::new(vec![flat], false);
        assert_eq!(flat.missing(&at("A")), made(&["A"]));
        assert_eq!(flat.missing(&at("A/B")), None);
    }

    #[test]
    fn attributes_win_over_names() {
        let folders = Folders::new(
            vec![
                raw("inbox", '/', None),
                raw("Pourriel", '/', Some(Role::Junk)),
                raw("Spam", '/', None),
                raw("Everything", '/', Some(Role::Virtual)),
                raw("Trash/Old", '/', None),
                raw("Trash", '/', Some(Role::Trash)),
                raw("Archive", '/', Some(Role::Archive)),
                raw("Archive/2025", '/', None),
            ],
            false,
        );
        for (name, place) in [
            ("inbox", Place::At(Location::Inbox)),
            ("Pourriel", Place::At(Location::Junk)),
            ("Spam", folder("Spam")),
            ("Everything", Place::Excluded),
            ("Trash/Old", Place::At(Location::Trash)),
            ("Archive", Place::At(Location::Archive)),
            ("Archive/2025", folder("Archive/2025")),
        ] {
            assert_eq!(folders.place(name), Some(&place), "{name}");
        }
        assert_eq!(folders.place("Nope"), None);
    }

    #[test]
    fn a_role_by_name_needs_a_single_match() {
        let one = named(
            &[
                "INBOX",
                "Corbeille",
                "&AMk-l&AOk-ments envoy&AOk-s",
                "Brouillons",
            ],
            '/',
        );
        assert_eq!(one.place("Corbeille"), Some(&Place::At(Location::Trash)));
        assert_eq!(
            one.place("&AMk-l&AOk-ments envoy&AOk-s"),
            Some(&Place::At(Location::Sent))
        );
        assert_eq!(one.place("Brouillons"), Some(&Place::Excluded));

        let two = named(&["INBOX", "Junk", "Spam", "Clients/Spam"], '/');
        assert_eq!(two.place("Junk"), Some(&folder("Junk")));
        assert_eq!(two.place("Spam"), Some(&folder("Spam")));
        assert_eq!(two.place("Clients/Spam"), Some(&folder("Clients/Spam")));
    }

    #[test]
    fn a_common_inbox_prefix_is_dropped() {
        let under = named(&["INBOX", "INBOX.Sent", "INBOX.A.B/C"], '.');
        assert_eq!(under.place("INBOX.Sent"), Some(&Place::At(Location::Sent)));
        assert_eq!(under.place("INBOX.A.B/C"), Some(&folder("A/B∕C")));

        let mixed = named(&["INBOX", "INBOX.A", "B"], '.');
        assert_eq!(mixed.place("INBOX.A"), Some(&folder("INBOX/A")));
    }

    #[test]
    fn bridge_labels_are_not_places() {
        let folders = Folders::new(
            vec![
                raw("INBOX", '/', None),
                raw("Folders/Clients/Acme", '/', None),
                raw("Labels/Mailbot: work", '/', None),
                raw("Labels/Mailbot: Verrouill&AOk-", '/', None),
                raw("Labels/Holidays", '/', None),
                raw("Recovered Messages", '/', None),
                raw("Starred", '/', Some(Role::Virtual)),
            ],
            true,
        );
        assert_eq!(
            folders.place("Folders/Clients/Acme"),
            Some(&folder("Clients/Acme"))
        );
        assert_eq!(folders.place("Labels/Holidays"), Some(&Place::Excluded));
        assert_eq!(folders.place("Recovered Messages"), Some(&Place::Excluded));
        let labels: Vec<_> = folders.tool_labels().map(|(_, tag)| tag.clone()).collect();
        assert_eq!(
            labels,
            [tags::ToolTag::Lock, tags::ToolTag::Key("work".into())]
        );
        assert_eq!(folders.mailbox().count(), 2);
    }

    #[test]
    fn a_folder_that_cannot_be_opened_is_not_listed() {
        let mut parent = raw("Clients", '/', None);
        parent.selectable = false;
        let folders = Folders::new(vec![parent, raw("Clients/Acme", '/', None)], false);
        assert_eq!(folders.place("Clients"), None);
        assert_eq!(folders.place("Clients/Acme"), Some(&folder("Clients/Acme")));
    }

    #[test]
    fn decodes_modified_utf7() {
        for (encoded, decoded) in [
            ("Verrouill&AOk-", "Verrouillé"),
            ("A&-B", "A&B"),
            ("&2D3eAA-", "😀"),
            ("a&b", "a&b"),
            ("&!!-x", "&!!-x"),
        ] {
            assert_eq!(decode_utf7(encoded), decoded, "{encoded}");
        }
    }

    #[test]
    fn names_give_no_role_on_bridge_nor_below_the_top() {
        let bridge = Folders::new(vec![raw("Trash", '/', None)], true);
        assert_eq!(bridge.place("Trash"), Some(&Place::Excluded));
        let path = Location::Folder(FolderPath::parse("Clients/Spam").unwrap());
        let nested = named(&["INBOX", "Clients/Spam"], '/');
        assert_eq!(nested.place("Clients/Spam"), Some(&Place::At(path)));
    }

    #[test]
    fn the_closest_role_wins_and_a_flat_name_is_not_split() {
        let inner = Folders::new(
            vec![
                raw("Trash", '/', Some(Role::Trash)),
                raw("Trash/Junk", '/', Some(Role::Junk)),
            ],
            false,
        );
        assert_eq!(inner.place("Trash/Junk"), Some(&Place::At(Location::Junk)));
        let flat = RawFolder {
            delimiter: None,
            ..raw("a/b", '/', None)
        };
        let path = Location::Folder(FolderPath::parse("a∕b").unwrap());
        let flat = Folders::new(vec![flat], false);
        assert_eq!(flat.place("a/b"), Some(&Place::At(path)));
    }
}
