//! What the open document allows, and what each action needs of it.
//!
//! The changes are refused in [`AppState`](crate::app::AppState), and what leaves
//! the program in [`Output`](crate::outputs::Output), so that no button, key or
//! gesture is a way around. The interface asks before, to say why.

use pdf_core::Allowed;

/// What has to be allowed for an action. The numbers are those of
/// `Restrictions.reason` in `ui/restrictions.slint`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    Print = 1,
    /// Copying, and what comes to the same: pictures of the pages.
    Copy = 2,
    Change = 3,
    /// Rotating, moving and deleting pages.
    Pages = 4,
    Comment = 5,
    FillForms = 6,
    /// For a new file without the limits: extracting, merging, protecting again.
    Everything = 7,
}

impl Need {
    pub fn met_by(self, allowed: &Allowed) -> bool {
        match self {
            Self::Print => allowed.print,
            Self::Copy => allowed.copy,
            Self::Change => allowed.change,
            Self::Pages => allowed.pages,
            Self::Comment => allowed.comment,
            Self::FillForms => allowed.fill_forms,
            Self::Everything => *allowed == Allowed::EVERYTHING,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_need_looks_at_its_own_permission() {
        let all = Allowed::EVERYTHING;
        for (need, without) in [
            (Need::Print, Allowed { print: false, ..all }),
            (Need::Copy, Allowed { copy: false, ..all }),
            (Need::Change, Allowed { change: false, ..all }),
            (Need::Pages, Allowed { pages: false, ..all }),
            (Need::Comment, Allowed { comment: false, ..all }),
            (Need::FillForms, Allowed { fill_forms: false, ..all }),
        ] {
            assert!(need.met_by(&all) && !need.met_by(&without), "{need:?}");
            // A file without the limits needs that there are none.
            assert!(Need::Everything.met_by(&all) && !Need::Everything.met_by(&without), "{need:?}");
            let others = [Need::Print, Need::Copy, Need::Change, Need::Pages, Need::Comment, Need::FillForms];
            assert!(others.into_iter().all(|other| other == need || other.met_by(&without)), "{need:?}");
        }
    }
}
