//! The skills that ship with Damaian (spec 121).
//!
//! They are offered the way popular providers are: listed, and without effect
//! until the user turns one on. That makes an ordinary user skill, a copy the
//! user owns and may edit, so everything in [`crate::skills`] holds for it
//! unchanged. This module only adds where the copy came from, which is what
//! lets a later version of the app offer a newer one.

use crate::config::{Config, ConfigOverlay, UserSkillEnablement};
use crate::error::{ClientError, Result as EngineResult};
use crate::hash::{create_id, sha256};
use crate::shared_file::write_replacing;
use crate::skills::{
    InvalidSkill, SkillManifest, SkillSource, audit_log, ensure_shown_hash,
    ensure_valid_skill_name, invalid_input_error, package_file_hashes, parse_package_files,
    publish_user_skill, real_package_dir, skill_needs_hash, skill_package_hash, user_skills_root,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// One file of a shipped package, by its path inside the package.
struct ShippedFile {
    path: &'static str,
    bytes: &'static [u8],
}

include!(concat!(env!("OUT_DIR"), "/popular_skills.rs"));

/// What the list says about a shipped skill beyond its own front matter, where
/// spec 118 would report these as ignored settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PopularSkillOrigin {
    pub name: &'static str,
    /// One line for the list. The description is written for the model.
    pub summary: &'static str,
    pub source: &'static str,
    pub source_url: Option<&'static str>,
    pub license: &'static str,
    /// Whether Damaian changed somebody else's work.
    pub adapted: bool,
}

const SUPERPOWERS_URL: Option<&str> = Some("https://github.com/obra/superpowers");

/// In the order the list shows them.
const ORIGINS: &[PopularSkillOrigin] = &[
    PopularSkillOrigin {
        name: "code-review",
        summary: "Review your changes and list what is wrong",
        source: "Damaian",
        source_url: None,
        license: "MIT",
        adapted: false,
    },
    PopularSkillOrigin {
        name: "test-driven-development",
        summary: "Write a failing test first, then the code",
        source: "Superpowers",
        source_url: SUPERPOWERS_URL,
        license: "MIT",
        adapted: true,
    },
    PopularSkillOrigin {
        name: "systematic-debugging",
        summary: "Find the cause before changing anything",
        source: "Superpowers",
        source_url: SUPERPOWERS_URL,
        license: "MIT",
        adapted: true,
    },
    PopularSkillOrigin {
        name: "web-guidance",
        summary: "Current practice for HTML, CSS and browser JavaScript",
        source: "Modern Web Guidance",
        source_url: Some("https://github.com/GoogleChrome/modern-web-guidance"),
        license: "CC-BY-4.0, code Apache-2.0",
        adapted: true,
    },
    PopularSkillOrigin {
        name: "write-a-skill",
        summary: "Turn your way of working into a skill",
        source: "Damaian",
        source_url: None,
        license: "MIT",
        adapted: false,
    },
];

/// A popular skill as the list shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PopularSkillListing {
    pub origin: PopularSkillOrigin,
    pub version: Option<String>,
    pub hash: String,
    /// The user has a skill of this name, whoever wrote it, so this one is not
    /// offered (requirement 8).
    pub in_use: bool,
    /// The user's skill of this name is a copy of this one, so removing it
    /// brings the original back.
    pub copied: bool,
    /// The user's copy was made from another version than the one that ships
    /// now, and they have not chosen to keep theirs.
    pub newer_version: bool,
}

/// A shipped package as a person reads it before turning it on. Nothing has
/// been written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PopularSkillReview {
    pub origin: PopularSkillOrigin,
    pub manifest: SkillManifest,
    pub files: Vec<String>,
    pub skill_md: String,
    pub hash: String,
}

/// What taking the shipped version would do to the user's copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewerPopularVersion {
    /// The shipped package, and the copy it would replace. Both go back with
    /// the decision.
    pub hash: String,
    pub current_hash: String,
    /// The user changed the copy, and those changes would be lost.
    pub edited: bool,
    /// Against the version the copy was made from.
    pub added: Vec<String>,
    pub changed: Vec<String>,
    pub removed: Vec<String>,
}

/// Where a user's copy came from (§5.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CopyRecord {
    hash: String,
    files: BTreeMap<String, String>,
    /// The shipped version the user chose to keep their own over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    declined: Option<String>,
}

type CopyRecords = BTreeMap<String, CopyRecord>;

/// Discovery skips names that start with a dot. This is a record of what
/// happened, not a setting, so it does not belong in the configuration.
fn records_path(config: &Config) -> PathBuf {
    user_skills_root(config).join(".popular.json")
}

/// A missing or unreadable file is no record: nothing is offered, and nothing
/// else depends on it.
fn read_records(config: &Config) -> CopyRecords {
    fs::read(records_path(config))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Sets or clears the record under one name. Clearing one that is not there
/// writes nothing.
pub(crate) fn set_copy_record(
    config: &Config,
    name: &str,
    record: Option<CopyRecord>,
) -> EngineResult<()> {
    let mut records = read_records(config);
    let had_one = match record {
        Some(record) => {
            records.insert(name.to_string(), record);
            true
        }
        None => records.remove(name).is_some(),
    };
    if !had_one {
        return Ok(());
    }
    let bytes = serde_json::to_vec_pretty(&records)
        .map_err(|error| ClientError::InvalidInput(error.to_string()))?;
    write_replacing(&records_path(config), &bytes)
}

/// A shipped package that passed the checks a folder goes through.
struct ShippedSkill {
    origin: PopularSkillOrigin,
    files: Vec<(&'static str, &'static [u8])>,
    manifest: SkillManifest,
    hash: String,
}

impl ShippedSkill {
    fn load(origin: PopularSkillOrigin, files: &[ShippedFile]) -> Result<Self, InvalidSkill> {
        let mut files: Vec<_> = files.iter().map(|file| (file.path, file.bytes)).collect();
        // The order a folder is hashed in: by the whole relative path.
        files.sort_by_key(|(path, _)| *path);
        let (manifest, hash) = parse_package_files(origin.name, &files)?;
        Ok(Self {
            origin,
            files,
            manifest,
            hash,
        })
    }

    fn record(&self) -> CopyRecord {
        CopyRecord {
            hash: self.hash.clone(),
            files: self
                .files
                .iter()
                .map(|(path, bytes)| (path.to_string(), sha256(bytes)))
                .collect(),
            declined: None,
        }
    }

    fn write_to(&self, folder: &Path) -> EngineResult<()> {
        for (path, bytes) in &self.files {
            let target = folder.join(path);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(target, bytes)?;
        }
        Ok(())
    }
}

/// The packages one build offers. Tests make their own to stand in for the
/// next version of the app.
struct Shelf(Vec<ShippedSkill>);

/// The packages of this build, checked and hashed once per process.
fn shipped() -> &'static Shelf {
    static SHIPPED: OnceLock<Shelf> = OnceLock::new();
    SHIPPED.get_or_init(|| {
        Shelf(
            ORIGINS
                .iter()
                .filter_map(|origin| {
                    let (_, files) = SHIPPED_FILES
                        .iter()
                        .find(|(name, _)| *name == origin.name)?;
                    // A test loads every package, so none is dropped here in a
                    // build that passed.
                    ShippedSkill::load(*origin, files).ok()
                })
                .collect(),
        )
    })
}

/// Every skill that ships with Damaian, in the order the list shows them.
pub fn list_popular_skills(config: &Config) -> Vec<PopularSkillListing> {
    shipped().list(config)
}

/// Reads one shipped skill for review.
pub fn read_popular_skill(name: &str) -> EngineResult<PopularSkillReview> {
    shipped().read(name)
}

/// Makes the user's own copy of a shipped skill, off. `shown_hash` is the hash
/// of the package the user was shown.
pub fn add_popular_skill(config: &Config, name: &str, shown_hash: &str) -> EngineResult<PathBuf> {
    shipped().add(config, name, shown_hash)
}

/// What a newer shipped version would change in the user's copy, or `None`
/// when there is none to offer.
pub fn newer_popular_version(config: &Config, name: &str) -> Option<NewerPopularVersion> {
    shipped().newer_version(config, name)
}

/// Replaces the user's copy with the shipped version they were shown. A skill
/// that was on stays on: the dialog showed what the new version needs, so it is
/// also the new look a change of needs asks for (requirement 12).
pub fn replace_with_popular_skill(
    config: &Config,
    name: &str,
    shown_hash: &str,
    current_hash: &str,
) -> EngineResult<PathBuf> {
    shipped().replace(config, name, shown_hash, current_hash)
}

/// Stops offering the shipped version the user was shown. The next different
/// one is offered again.
pub fn keep_own_skill_version(config: &Config, name: &str, shown_hash: &str) -> EngineResult<()> {
    shipped().keep_own(config, name, shown_hash)
}

impl Shelf {
    fn find(&self, name: &str) -> EngineResult<&ShippedSkill> {
        self.0
            .iter()
            .find(|skill| skill.origin.name == name)
            .ok_or_else(|| {
                ClientError::InvalidInput(format!("Damaian ships no skill named `{name}`"))
            })
    }

    fn list(&self, config: &Config) -> Vec<PopularSkillListing> {
        let root = user_skills_root(config);
        let records = read_records(config);
        self.0
            .iter()
            .map(|skill| {
                let name = skill.origin.name;
                let in_use = fs::symlink_metadata(root.join(name)).is_ok();
                PopularSkillListing {
                    origin: skill.origin,
                    version: skill.manifest.version.clone(),
                    hash: skill.hash.clone(),
                    in_use,
                    copied: in_use && records.contains_key(name),
                    newer_version: in_use
                        && records
                            .get(name)
                            .is_some_and(|record| is_newer(skill, record)),
                }
            })
            .collect()
    }

    fn read(&self, name: &str) -> EngineResult<PopularSkillReview> {
        let skill = self.find(name)?;
        let skill_md = skill
            .files
            .iter()
            .find(|(path, _)| *path == "SKILL.md")
            .map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
            .unwrap_or_default();
        Ok(PopularSkillReview {
            origin: skill.origin,
            manifest: skill.manifest.clone(),
            files: skill
                .files
                .iter()
                .map(|(path, _)| path.to_string())
                .collect(),
            skill_md,
            hash: skill.hash.clone(),
        })
    }

    fn add(&self, config: &Config, name: &str, shown_hash: &str) -> EngineResult<PathBuf> {
        let skill = self.find(name)?;
        ensure_shown_hash(name, shown_hash, &skill.hash)?;
        publish_user_skill(config, name, &skill.hash, Some(skill.record()), |folder| {
            skill.write_to(folder)
        })
    }

    fn newer_version(&self, config: &Config, name: &str) -> Option<NewerPopularVersion> {
        let skill = self.find(name).ok()?;
        let record = read_records(config).remove(name)?;
        if !is_newer(skill, &record) {
            return None;
        }
        let copy = real_package_dir(&user_skills_root(config), name)?;
        let current_hash = skill_package_hash(&copy).ok()?;
        let mut current = package_file_hashes(&copy).ok()?;
        // Finder may leave one of these when the user opens the folder. It is
        // not something they wrote.
        current.retain(|path, _| path.rsplit('/').next() != Some(".DS_Store"));

        let shipped = skill.record().files;
        let missing_from = |other: &BTreeMap<String, String>, files: &BTreeMap<String, String>| {
            files
                .keys()
                .filter(|path| !other.contains_key(*path))
                .cloned()
                .collect::<Vec<_>>()
        };
        Some(NewerPopularVersion {
            hash: skill.hash.clone(),
            current_hash,
            edited: current != record.files,
            added: missing_from(&record.files, &shipped),
            removed: missing_from(&shipped, &record.files),
            changed: shipped
                .iter()
                .filter(|(path, hash)| record.files.get(*path).is_some_and(|old| old != *hash))
                .map(|(path, _)| path.clone())
                .collect(),
        })
    }

    fn replace(
        &self,
        config: &Config,
        name: &str,
        shown_hash: &str,
        current_hash: &str,
    ) -> EngineResult<PathBuf> {
        ensure_valid_skill_name(name)?;
        let skill = self.find(name)?;
        ensure_shown_hash(name, shown_hash, &skill.hash)?;
        let root = user_skills_root(config);
        let copy = real_package_dir(&root, name)
            .ok_or_else(|| ClientError::InvalidInput(format!("Skill `{name}` is not installed")))?;
        let old_record = read_records(config).remove(name).ok_or_else(|| {
            ClientError::InvalidInput(format!(
                "Your skill `{name}` was not made from one that ships with Damaian"
            ))
        })?;

        let id = create_id("skill");
        let incoming = root.join(format!(".adding-{name}-{id}"));
        let outgoing = root.join(format!(".replaced-{name}-{id}"));
        fs::create_dir(&incoming)?;
        let swapped = (|| {
            skill.write_to(&incoming)?;
            // As late as possible: an edit saved while the dialog was open must
            // not be lost without the user having been told about it.
            let current = skill_package_hash(&copy).map_err(invalid_input_error)?;
            ensure_shown_hash(name, current_hash, &current)?;
            fs::rename(&copy, &outgoing)?;
            if let Err(error) = fs::rename(&incoming, &copy) {
                fs::rename(&outgoing, &copy)?;
                return Err(error.into());
            }
            Ok(())
        })();
        if let Err(error) = swapped {
            let _ = fs::remove_dir_all(&incoming);
            return Err(error);
        }

        // The configuration is written last, so a failure up to and including
        // it leaves the old enablement as it was.
        let recorded = set_copy_record(config, name, Some(skill.record()))
            .and_then(|()| renew_enablement(config, name, &skill.manifest));
        if let Err(error) = recorded {
            fs::rename(&copy, &incoming)?;
            fs::rename(&outgoing, &copy)?;
            let _ = fs::remove_dir_all(&incoming);
            let _ = set_copy_record(config, name, Some(old_record));
            return Err(error);
        }
        let _ = fs::remove_dir_all(&outgoing);

        audit_log(config).record(
            "skill_replaced",
            &[
                ("skillName", name.to_string()),
                ("source", SkillSource::User.as_str().to_string()),
                ("origin", "popular".to_string()),
                ("previousHash", current_hash.to_string()),
                ("hash", skill.hash.clone()),
            ],
        )?;
        Ok(copy)
    }

    fn keep_own(&self, config: &Config, name: &str, shown_hash: &str) -> EngineResult<()> {
        let skill = self.find(name)?;
        ensure_shown_hash(name, shown_hash, &skill.hash)?;
        let mut record = read_records(config).remove(name).ok_or_else(|| {
            ClientError::InvalidInput(format!(
                "Your skill `{name}` was not made from one that ships with Damaian"
            ))
        })?;
        record.declined = Some(skill.hash.clone());
        set_copy_record(config, name, Some(record))
    }
}

/// Compared by content, not by version number, so a forgotten version number
/// cannot hide a change (D4).
fn is_newer(skill: &ShippedSkill, record: &CopyRecord) -> bool {
    skill.hash != record.hash && record.declined.as_ref() != Some(&skill.hash)
}

/// Moves an enablement the skill already has to the needs of its new package.
/// A skill that is off, everywhere or in one repository, stays off.
fn renew_enablement(config: &Config, name: &str, manifest: &SkillManifest) -> EngineResult<()> {
    let path = config.user_config_path();
    let mut overlay = ConfigOverlay::load_or_default(&path)?;
    if !matches!(
        overlay.skill_enabled_user.get(name),
        Some(UserSkillEnablement::Needs { .. })
    ) {
        return Ok(());
    }
    let needs = skill_needs_hash(&manifest.declared);
    overlay.set(&format!("skill_enabled.user.{name}"), &needs)?;
    overlay.save(&path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::{
        SkillState, add_user_skill, enable_shown_user_skill, list_skills, load_package,
        remove_user_skill, set_skill_enabled,
    };
    use std::os::unix::fs::PermissionsExt;

    const NAME: &str = "made-up";
    const OLD: &[ShippedFile] = &[
        ShippedFile {
            path: "SKILL.md",
            bytes: b"---\nname: made-up\ndescription: For tests.\n---\nOld text.\n",
        },
        // Sorts after `a/b.md` by whole path but before it by component.
        ShippedFile {
            path: "a.md",
            bytes: b"kept\n",
        },
        ShippedFile {
            path: "a/b.md",
            bytes: b"dropped later\n",
        },
    ];
    const NEW: &[ShippedFile] = &[
        ShippedFile {
            path: "SKILL.md",
            bytes: b"---\nname: made-up\ndescription: For tests.\n---\nNew text.\n",
        },
        ShippedFile {
            path: "a.md",
            bytes: b"kept\n",
        },
        ShippedFile {
            path: "c.md",
            bytes: b"added\n",
        },
    ];
    const NEW_NEEDS: &[ShippedFile] = &[ShippedFile {
        path: "SKILL.md",
        bytes: b"---\nname: made-up\ndescription: For tests.\ntools: [read_file]\n---\nNew.\n",
    }];

    fn shelf(files: &[ShippedFile]) -> Shelf {
        let origin = PopularSkillOrigin {
            name: NAME,
            ..ORIGINS[0]
        };
        Shelf(vec![ShippedSkill::load(origin, files).expect("valid")])
    }

    struct Fixture {
        root: PathBuf,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::set_permissions(self.skills(), fs::Permissions::from_mode(0o755));
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(create_id("damaian-popular"));
            fs::create_dir_all(root.join("repo")).unwrap();
            Self { root }
        }

        fn repo(&self) -> PathBuf {
            self.root.join("repo")
        }

        fn config(&self) -> Config {
            let base = Config {
                data_dir: self.root.join("data"),
                enable_index_watcher: false,
                ..Config::default()
            };
            let path = base.user_config_path();
            Config::load_scoped(base, Some(&path), None, None, None)
                .expect("the configuration loads")
                .0
        }

        fn skills(&self) -> PathBuf {
            self.root.join("data/skills")
        }

        fn copy(&self) -> PathBuf {
            self.skills().join(NAME)
        }

        /// Names in the skills folder, hidden ones included.
        fn entries(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(self.skills())
                .map(|entries| {
                    entries
                        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                        .collect()
                })
                .unwrap_or_default();
            names.sort();
            names
        }

        fn state(&self) -> Option<SkillState> {
            list_skills(&self.config(), self.repo())
                .into_iter()
                .find(|skill| skill.name == NAME)
                .map(|skill| skill.state)
        }

        fn turn_on(&self, shelf: &Shelf) {
            let hash = shelf.0[0].hash.clone();
            shelf.add(&self.config(), NAME, &hash).expect("added");
            enable_shown_user_skill(&self.config(), self.repo(), NAME, &hash).expect("enabled");
        }

        fn replace(&self, shelf: &Shelf) -> EngineResult<PathBuf> {
            let newer = shelf.newer_version(&self.config(), NAME).expect("offered");
            shelf.replace(&self.config(), NAME, &newer.hash, &newer.current_hash)
        }
    }

    #[test]
    fn every_folder_ships_with_an_origin_and_is_valid() {
        let folders: Vec<_> = SHIPPED_FILES.iter().map(|(name, _)| *name).collect();
        let mut origins: Vec<_> = ORIGINS.iter().map(|origin| origin.name).collect();
        origins.sort_unstable();
        assert_eq!(folders, origins);
        for origin in ORIGINS {
            let (_, files) = SHIPPED_FILES
                .iter()
                .find(|(name, _)| *name == origin.name)
                .unwrap();
            let skill = ShippedSkill::load(*origin, files)
                .unwrap_or_else(|error| panic!("{}: {error}", origin.name));
            assert!(skill.manifest.ignored_keys.is_empty(), "{}", origin.name);
            assert!(!origin.summary.is_empty(), "{}", origin.name);
        }
        assert_eq!(shipped().0.len(), ORIGINS.len());
    }

    /// Acceptance 7. These texts were written for other tools, so what must not
    /// survive the next import is named here.
    #[test]
    fn shipped_packages_need_nothing_damaian_does_not_have() {
        for skill in &shipped().0 {
            let name = skill.origin.name;
            let has = |path: &str| skill.files.iter().any(|(file, _)| *file == path);
            assert_eq!(
                has("LICENSE") && has("SOURCE.md"),
                skill.origin.adapted,
                "{name}"
            );
            for (path, bytes) in &skill.files {
                let text = std::str::from_utf8(bytes).expect("shipped files are text");
                assert!(
                    path.ends_with(".md") || *path == "LICENSE",
                    "{name}/{path} is not a text to read"
                );
                assert!(!text.starts_with("#!"), "{name}/{path} is a script");
                if *path == "SOURCE.md" {
                    continue;
                }
                for foreign in [
                    "npx -y modern-web-guidance",
                    "modern-web-guidance@",
                    "superpowers:",
                    "human partner",
                    "subagent",
                    "~/.claude",
                ] {
                    assert!(!text.contains(foreign), "{name}/{path}: {foreign}");
                }
            }
            // A reference file nothing points to is never read.
            let skill_md = shipped().read(name).unwrap().skill_md;
            for (path, _) in &skill.files {
                // Listed by topic; the next test reads that list.
                if path.starts_with("guides/") {
                    continue;
                }
                assert!(
                    ["SKILL.md", "LICENSE", "SOURCE.md"].contains(path) || skill_md.contains(path),
                    "{name}: SKILL.md does not mention {path}"
                );
            }
        }
    }

    /// Acceptance 7: the list in `SKILL.md` and the files are the same set, and
    /// a guide only points to guides that ship.
    #[test]
    fn web_guidance_lists_every_guide_once_and_every_reference_leads_somewhere() {
        let skill = shipped().find("web-guidance").unwrap();
        let guides: Vec<&str> = skill
            .files
            .iter()
            .map(|(path, _)| *path)
            .filter(|path| path.starts_with("guides/"))
            .collect();
        let skill_md = shipped().read("web-guidance").unwrap().skill_md;
        let (_, list) = skill_md.split_once("<!-- guide list -->").unwrap();
        let (list, _) = list.split_once("<!-- end of guide list -->").unwrap();
        let mut listed = Vec::new();
        for line in list.trim().lines() {
            let (topic, names) = line
                .strip_prefix("- **")
                .and_then(|line| line.split_once("**: "))
                .unwrap_or_else(|| panic!("not a topic: {line}"));
            listed.extend(
                names
                    .split(", ")
                    .map(|name| format!("guides/{topic}/{name}.md")),
            );
        }
        listed.sort();
        assert_eq!(listed, guides);

        for (path, bytes) in &skill.files {
            let text = std::str::from_utf8(bytes).unwrap();
            for reference in text.split("`guides/").skip(1) {
                let target = format!("guides/{}", reference.split('`').next().unwrap());
                assert!(
                    target.contains('<') || guides.contains(&target.as_str()),
                    "{path} points to {target}"
                );
            }
        }
    }

    #[test]
    fn listing_and_reading_write_nothing_and_offer_nothing_to_a_turn() {
        let fixture = Fixture::new();
        let config = fixture.config();
        let shelf = shelf(OLD);
        assert!(!shelf.list(&config)[0].in_use && !shelf.list(&config)[0].copied);
        let review = shelf.read(NAME).unwrap();
        assert!(review.skill_md.contains("Old text."));
        assert_eq!(review.files, ["SKILL.md", "a.md", "a/b.md"]);
        assert!(shelf.newer_version(&config, NAME).is_none());
        assert!(!config.data_dir.exists());
        assert_eq!(fixture.state(), None);
    }

    #[test]
    fn a_copy_has_the_shipped_hash_and_starts_off() {
        let fixture = Fixture::new();
        let shelf = shelf(OLD);
        let hash = shelf.0[0].hash.clone();
        let copy = shelf.add(&fixture.config(), NAME, &hash).unwrap();
        assert_eq!(load_package(&copy).unwrap().hash, hash);
        assert_eq!(fixture.state(), Some(SkillState::Disabled));
        let listed = &shelf.list(&fixture.config())[0];
        assert!(listed.in_use && !listed.newer_version);
        assert_eq!(fixture.entries(), [".popular.json", NAME]);
    }

    #[test]
    fn a_wrong_hash_an_existing_name_or_a_failed_write_adds_nothing() {
        let fixture = Fixture::new();
        let shelf = shelf(OLD);
        let hash = shelf.0[0].hash.clone();
        assert!(shelf.add(&fixture.config(), NAME, "sha256:0").is_err());
        assert!(shelf.add(&fixture.config(), "unknown", &hash).is_err());
        assert!(fixture.entries().is_empty());

        fs::create_dir_all(fixture.skills()).unwrap();
        fs::set_permissions(fixture.skills(), fs::Permissions::from_mode(0o555)).unwrap();
        assert!(shelf.add(&fixture.config(), NAME, &hash).is_err());
        fs::set_permissions(fixture.skills(), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(fixture.entries().is_empty());

        fs::create_dir(fixture.copy()).unwrap();
        fs::write(fixture.copy().join("mine.md"), "mine").unwrap();
        let error = shelf.add(&fixture.config(), NAME, &hash).unwrap_err();
        assert!(error.to_string().contains("already exists"), "{error}");
        assert_eq!(fixture.entries(), [NAME]);
        assert!(shelf.list(&fixture.config())[0].in_use);
    }

    #[test]
    fn a_new_version_is_offered_with_what_it_changes_and_leaves_the_copy_alone() {
        let fixture = Fixture::new();
        fixture.turn_on(&shelf(OLD));
        let before = load_package(fixture.copy()).unwrap();

        let next = shelf(NEW);
        assert!(next.list(&fixture.config())[0].newer_version);
        let newer = next.newer_version(&fixture.config(), NAME).unwrap();
        assert_eq!(newer.added, ["c.md"]);
        assert_eq!(newer.changed, ["SKILL.md"]);
        assert_eq!(newer.removed, ["a/b.md"]);
        assert!(!newer.edited);
        assert_eq!(load_package(fixture.copy()).unwrap(), before);

        fs::write(fixture.copy().join(".DS_Store"), "finder").unwrap();
        assert!(!next.newer_version(&fixture.config(), NAME).unwrap().edited);
        fs::write(fixture.copy().join("a.md"), "my words\n").unwrap();
        assert!(next.newer_version(&fixture.config(), NAME).unwrap().edited);
    }

    #[test]
    fn using_the_new_version_replaces_the_copy_and_keeps_it_on() {
        for files in [NEW, NEW_NEEDS] {
            let fixture = Fixture::new();
            fixture.turn_on(&shelf(OLD));
            let next = shelf(files);
            fixture.replace(&next).expect("replaced");
            assert_eq!(load_package(fixture.copy()).unwrap().hash, next.0[0].hash);
            assert_eq!(fixture.state(), Some(SkillState::Active));
            assert!(next.newer_version(&fixture.config(), NAME).is_none());
            assert_eq!(fixture.entries(), [".popular.json", NAME]);
        }
    }

    #[test]
    fn using_the_new_version_does_not_turn_a_skill_on() {
        let fixture = Fixture::new();
        fixture.turn_on(&shelf(OLD));
        set_skill_enabled(&fixture.config(), fixture.repo(), NAME, false).unwrap();
        fixture.replace(&shelf(NEW_NEEDS)).expect("replaced");
        assert_eq!(fixture.state(), Some(SkillState::Disabled));
    }

    #[test]
    fn a_copy_edited_while_the_dialog_was_open_is_not_replaced() {
        let fixture = Fixture::new();
        fixture.turn_on(&shelf(OLD));
        let next = shelf(NEW);
        let newer = next.newer_version(&fixture.config(), NAME).unwrap();
        fs::write(fixture.copy().join("a.md"), "my words\n").unwrap();
        assert!(
            next.replace(&fixture.config(), NAME, &newer.hash, &newer.current_hash)
                .is_err()
        );
        assert!(
            next.replace(&fixture.config(), NAME, "sha256:0", &newer.current_hash)
                .is_err()
        );
        assert_eq!(
            fs::read_to_string(fixture.copy().join("a.md")).unwrap(),
            "my words\n"
        );
        assert_eq!(fixture.entries(), [".popular.json", NAME]);
    }

    #[test]
    fn a_failed_replacement_brings_back_the_copy_and_its_enablement() {
        let fixture = Fixture::new();
        fixture.turn_on(&shelf(OLD));
        let next = shelf(NEW_NEEDS);
        let newer = next.newer_version(&fixture.config(), NAME).unwrap();
        let config = fixture.config();
        // A configuration that cannot be read back is the last thing that can
        // fail, after the folders were swapped.
        let path = config.user_config_path();
        let saved = fs::read(&path).unwrap();
        fs::write(&path, [0xff, 0xfe]).unwrap();
        assert!(
            next.replace(&config, NAME, &newer.hash, &newer.current_hash)
                .is_err()
        );
        fs::write(&path, saved).unwrap();
        assert_eq!(
            load_package(fixture.copy()).unwrap().hash,
            newer.current_hash
        );
        assert_eq!(fixture.state(), Some(SkillState::Active));
        assert!(next.newer_version(&fixture.config(), NAME).is_some());
        assert_eq!(fixture.entries(), [".popular.json", NAME]);
    }

    #[test]
    fn keeping_ones_own_version_lasts_until_the_next_different_one() {
        let fixture = Fixture::new();
        fixture.turn_on(&shelf(OLD));
        let next = shelf(NEW);
        next.keep_own(&fixture.config(), NAME, &next.0[0].hash)
            .unwrap();
        assert!(!next.list(&fixture.config())[0].newer_version);
        assert!(next.newer_version(&fixture.config(), NAME).is_none());
        assert!(shelf(NEW_NEEDS).list(&fixture.config())[0].newer_version);
    }

    #[test]
    fn removing_the_copy_offers_the_original_again() {
        let fixture = Fixture::new();
        let shelf = shelf(OLD);
        fixture.turn_on(&shelf);
        fs::write(fixture.copy().join("a.md"), "my words\n").unwrap();
        remove_user_skill(&fixture.config(), fixture.repo(), NAME).unwrap();
        assert!(!shelf.list(&fixture.config())[0].in_use);
        assert!(read_records(&fixture.config()).is_empty());

        let hash = shelf.0[0].hash.clone();
        let copy = shelf.add(&fixture.config(), NAME, &hash).unwrap();
        assert_eq!(load_package(copy).unwrap().hash, hash);
        assert_eq!(fixture.state(), Some(SkillState::Disabled));
    }

    #[test]
    fn a_skill_of_the_users_own_is_never_offered_a_new_version() {
        let fixture = Fixture::new();
        fixture.turn_on(&shelf(OLD));
        // Deleted by hand, so its record stays until another package takes the
        // name.
        fs::remove_dir_all(fixture.copy()).unwrap();
        let own = fixture.root.join(NAME);
        fs::create_dir(&own).unwrap();
        fs::write(
            own.join("SKILL.md"),
            "---\nname: made-up\ndescription: Mine.\n---\nMine.\n",
        )
        .unwrap();
        add_user_skill(&fixture.config(), &own).unwrap();
        let next = shelf(NEW);
        let listed = &next.list(&fixture.config())[0];
        assert!(listed.in_use && !listed.newer_version);
        assert!(
            next.keep_own(&fixture.config(), NAME, &listed.hash)
                .is_err()
        );
    }

    #[test]
    fn an_unreadable_record_file_means_no_offer() {
        let fixture = Fixture::new();
        fixture.turn_on(&shelf(OLD));
        fs::write(records_path(&fixture.config()), "not json").unwrap();
        assert!(!shelf(NEW).list(&fixture.config())[0].newer_version);
        assert_eq!(fixture.state(), Some(SkillState::Active));
    }
}
