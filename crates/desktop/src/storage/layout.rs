use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use client_core::{
    drafts::{DraftId, Scope},
    workspace::TabId,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::dock::Feature;

const VERSION: u32 = 1;
const MAX_BYTES: u64 = 1024 * 1024;
const MAX_DEPTH: usize = 12;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Layout {
    pub root: Option<Pane>,
    pub active: Option<TabId>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub enum Pane {
    Tabs {
        tabs: Vec<TabDescriptor>,
        active: TabId,
    },
    Split {
        horizontal: bool,
        fraction: f32,
        first: Box<Pane>,
        second: Box<Pane>,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct TabDescriptor {
    pub id: TabId,
    pub feature: Feature,
    pub draft: Option<DraftId>,
}

impl Layout {
    fn valid(&self) -> bool {
        let mut tabs = HashSet::new();
        let mut drafts = HashSet::new();
        match (&self.root, self.active) {
            (None, None) => true,
            (Some(root), Some(active)) => {
                root.valid(0, &mut tabs, &mut drafts) && tabs.contains(&active)
            }
            _ => false,
        }
    }
}

impl Pane {
    fn valid(&self, depth: usize, ids: &mut HashSet<TabId>, drafts: &mut HashSet<DraftId>) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        match self {
            Self::Tabs { tabs, active } => {
                tabs.iter().any(|tab| tab.id == *active)
                    && tabs.iter().all(|tab| {
                        (1..=u64::MAX / 2).contains(&tab.id.get())
                            && ids.insert(tab.id)
                            && match (tab.feature, tab.draft) {
                                (Feature::Receipt | Feature::Sales, Some(draft)) => {
                                    drafts.insert(draft)
                                }
                                (Feature::Receipt, None) | (_, Some(_)) => false,
                                _ => true,
                            }
                    })
            }
            Self::Split {
                fraction,
                first,
                second,
                ..
            } => {
                (0.0..=1.0).contains(fraction)
                    && first.valid(depth + 1, ids, drafts)
                    && second.valid(depth + 1, ids, drafts)
            }
        }
    }
}

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Format(serde_json::Error),
    Invalid,
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Format(error)
    }
}

#[derive(Deserialize, Serialize)]
struct FileContents {
    version: u32,
    origin: String,
    epoch: String,
    actor: i32,
    layout: Layout,
}

pub fn path(directory: &Path, scope: &Scope) -> PathBuf {
    let mut digest = Sha256::new();
    digest.update(scope.origin().as_bytes());
    digest.update(scope.deployment_epoch().as_bytes());
    digest.update(scope.actor().to_be_bytes());
    directory.join(format!("{:x}.json", digest.finalize()))
}

pub fn load(directory: &Path, scope: &Scope) -> Result<Option<Layout>, Error> {
    let file = match File::open(path(directory, scope)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(Error::Invalid);
    }
    let contents: FileContents = serde_json::from_slice(&bytes)?;
    if contents.version != VERSION
        || Scope::from_verified_context(&contents.origin, &contents.epoch, contents.actor).as_ref()
            != Some(scope)
        || !contents.layout.valid()
    {
        return Err(Error::Invalid);
    }
    Ok(Some(contents.layout))
}

pub fn save(directory: &Path, scope: &Scope, layout: Layout) -> Result<(), Error> {
    if !layout.valid() {
        return Err(Error::Invalid);
    }
    let contents = FileContents {
        version: VERSION,
        origin: scope.origin().to_owned(),
        epoch: scope.deployment_epoch().to_string(),
        actor: scope.actor(),
        layout,
    };
    let bytes = serde_json::to_vec(&contents)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(Error::Invalid);
    }
    fs::create_dir_all(directory)?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    temporary.write_all(&bytes)?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(path(directory, scope))
        .map_err(|error| error.error)?;
    Ok(())
}
