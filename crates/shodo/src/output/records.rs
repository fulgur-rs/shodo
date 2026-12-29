//! A single compact run has no tabs, overlays or discretionary hyphen.
//! Use the space for those vector headers to hold the record itself.
use crate::line::{
    fragments::{FragmentRecord, TabSlot},
    reshape::EdgeOverlay,
};

#[derive(Clone)]
pub(crate) enum Records {
    Single(FragmentRecord),
    List {
        records: Vec<FragmentRecord>,
        tabs: Vec<TabSlot>,
        pending: Vec<EdgeOverlay>,
        visible_hyphen: Option<u32>,
    },
}

impl Records {
    pub(crate) fn tabs(&self) -> &[TabSlot] {
        match self {
            Self::Single(_) => &[],
            Self::List { tabs, .. } => tabs,
        }
    }

    pub(super) fn visible_hyphen(&self) -> Option<u32> {
        match self {
            Self::Single(_) => None,
            Self::List { visible_hyphen, .. } => *visible_hyphen,
        }
    }
}

impl std::ops::Deref for Records {
    type Target = [FragmentRecord];
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Single(record) => std::slice::from_ref(record),
            Self::List { records, .. } => records,
        }
    }
}

impl std::ops::DerefMut for Records {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            Self::Single(record) => std::slice::from_mut(record),
            Self::List { records, .. } => records,
        }
    }
}

impl<'a> IntoIterator for &'a Records {
    type Item = &'a FragmentRecord;
    type IntoIter = std::slice::Iter<'a, FragmentRecord>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}
