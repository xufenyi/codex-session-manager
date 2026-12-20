use std::path::PathBuf;

use jiff::Timestamp;
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct Rollout {
    pub id: Uuid,
    pub path: PathBuf,
    pub archived: bool,
    pub compressed: bool,
    pub size: u64,
    pub modified: Option<Timestamp>,
}

#[derive(Clone, Debug)]
pub struct Session {
    pub id: Uuid,
    pub title: String,
    pub updated: Option<Timestamp>,
    pub history: Vec<String>,
    pub rollouts: Vec<Rollout>,
}

impl Session {
    pub fn size(&self) -> u64 {
        self.rollouts.iter().map(|rollout| rollout.size).sum()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scope {
    #[default]
    All,
    Active,
    Archived,
    IndexOnly,
}

impl Scope {
    pub fn includes(self, rollout: &Rollout) -> bool {
        match self {
            Self::All => true,
            Self::Active => !rollout.archived,
            Self::Archived => rollout.archived,
            Self::IndexOnly => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Recent,
    Title,
    Size,
}

#[derive(Clone, Debug, Default)]
pub struct Filters {
    pub query: String,
    pub scope: Scope,
    pub sort: Sort,
}

impl Filters {
    pub fn candidates(&self, sessions: &[Session]) -> Vec<usize> {
        let mut candidates: Vec<_> = sessions
            .iter()
            .enumerate()
            .filter_map(|(index, session)| {
                let in_scope = match self.scope {
                    Scope::All => true,
                    Scope::Active => session.rollouts.iter().any(|file| !file.archived),
                    Scope::Archived => session.rollouts.iter().any(|file| file.archived),
                    Scope::IndexOnly => session.rollouts.is_empty(),
                };
                in_scope.then_some(index)
            })
            .collect();
        candidates.sort_by(|left, right| {
            let left = &sessions[*left];
            let right = &sessions[*right];
            let order = match self.sort {
                Sort::Recent => right.updated.cmp(&left.updated),
                Sort::Title => left.title.to_lowercase().cmp(&right.title.to_lowercase()),
                Sort::Size => right.size().cmp(&left.size()),
            };
            order.then_with(|| left.id.cmp(&right.id))
        });
        candidates
    }
}
