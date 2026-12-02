//! The walkthrough layout's own view: which slide is on screen, and the
//! rows it shows.

use std::borrow::Cow;
use std::collections::HashSet;

use diffler_core::model::{DiffModel, FileDiff};
use diffler_core::session::Session;
use diffler_core::walkthrough::Walkthrough;

use crate::app::composer::card_budget;
use crate::app::walkthrough::{
    CachedBody, blocks, body_hash, has_figure, is_text_stop, slide_comments, summary_figure_key,
};

use super::{DiffRow, DiffView, RowCopy, blocks_of, summary_display};

/// The slide the walkthrough layout shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Slide {
    /// A stop's slide, by index into the walkthrough's `stops`.
    Stop(usize),
    /// A comment outside every stop's region, shown as a slide of its own.
    AdHoc(String),
    /// The walkthrough's own summary: one card, no code rows, the sidebar's
    /// leading slide where the walkthrough has one.
    Summary,
}

#[cfg(test)]
thread_local! {
    static MERGE_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many times [`DiffView::model_with_context`] has cloned and merged a
/// model on this thread, so a test can check a render reuses the cache.
#[cfg(test)]
pub(crate) fn merge_count() -> usize {
    MERGE_COUNT.with(std::cell::Cell::get)
}

impl DiffView {
    /// `base`'s files, plus `context_files` appended after them, a path
    /// already in `base` never duplicated. Free-standing so a caller holding
    /// disjoint field borrows can compose it while `ensure_rows` mutates the
    /// view. It clones `base`'s files whenever there is anything to append, so
    /// the render path reads the cached result.
    pub(crate) fn model_with_context<'a>(
        base: &'a DiffModel,
        context_files: &'a [FileDiff],
    ) -> Cow<'a, DiffModel> {
        if context_files.is_empty() {
            return Cow::Borrowed(base);
        }
        #[cfg(test)]
        MERGE_COUNT.with(|count| count.set(count.get() + 1));
        let mut files = base.files.clone();
        for extra in context_files {
            if !files.iter().any(|file| file.path == extra.path) {
                files.push(extra.clone());
            }
        }
        Cow::Owned(DiffModel { files })
    }

    /// Parse the bodies that hold a figure, reusing what is already parsed for
    /// the same body at the same width. The walkthrough's summary is cached
    /// under `summary_figure_key`.
    pub(super) fn ensure_figures(&mut self, session: &Session) {
        let width = card_budget(self.wrap_width);
        let mut live = HashSet::new();
        for comment in &session.comments {
            if !has_figure(&comment.body) {
                continue;
            }
            live.insert(comment.id.clone());
            let hash = body_hash(&comment.body, width);
            if self
                .figures
                .get(&comment.id)
                .is_some_and(|cached| cached.hash == hash)
            {
                continue;
            }
            self.figures.insert(
                comment.id.clone(),
                CachedBody {
                    hash,
                    blocks: blocks(&comment.body, width),
                },
            );
            self.figures_dirty = true;
        }
        let summary = self.active_walkthrough(session).and_then(|walkthrough| {
            let body = walkthrough.summary.as_ref()?;
            has_figure(body).then(|| (summary_figure_key(&walkthrough.id), body.clone()))
        });
        if let Some((key, body)) = summary {
            live.insert(key.clone());
            let hash = body_hash(&body, width);
            if self
                .figures
                .get(&key)
                .is_none_or(|cached| cached.hash != hash)
            {
                self.figures.insert(
                    key,
                    CachedBody {
                        hash,
                        blocks: blocks(&body, width),
                    },
                );
                self.figures_dirty = true;
            }
        }
        self.figures.retain(|id, _| live.contains(id));
    }

    /// Whether a figure has been parsed afresh since this was last asked, so
    /// the caller knows to read the files its nodes name.
    pub(crate) fn take_figures_dirty(&mut self) -> bool {
        std::mem::take(&mut self.figures_dirty)
    }

    /// The walkthrough this layout shows: the one in this source's session.
    /// We keep it a method so every call site reads it off the view.
    #[allow(clippy::unused_self)]
    pub(crate) fn active_walkthrough<'a>(&self, session: &'a Session) -> Option<&'a Walkthrough> {
        session.walkthrough.as_ref()
    }

    /// The comment the slide on screen is built around, by index into the
    /// session's comments: the ad hoc comment when one is open, else the
    /// current stop. `Slide::Summary` has none.
    pub(crate) fn slide_primary(&self, session: &Session) -> Option<usize> {
        let walkthrough = self.active_walkthrough(session)?;
        let id: &str = match &self.slide {
            Some(Slide::AdHoc(id)) => id,
            Some(Slide::Stop(index)) => walkthrough.stops.get(*index)?,
            Some(Slide::Summary) => return None,
            None => walkthrough.stops.first()?,
        };
        session.comments.iter().position(|comment| comment.id == id)
    }

    /// Clamp a slide that the session has outgrown: a stop index past the end
    /// falls back to the last stop, or to nothing when none are left, and a
    /// deleted ad hoc comment falls back to nothing.
    pub(super) fn validate_slide(&mut self, session: &Session) {
        let Some(walkthrough) = self.active_walkthrough(session) else {
            self.slide = None;
            return;
        };
        match &self.slide {
            Some(Slide::Stop(index)) if *index >= walkthrough.stops.len() => {
                self.slide = walkthrough.stops.len().checked_sub(1).map(Slide::Stop);
            }
            Some(Slide::AdHoc(id)) if session.comment(id).is_none() => {
                self.slide = None;
            }
            _ => {}
        }
    }

    /// The slide on screen: the summary card, a text stop's own card, or
    /// else the stop's whole file, read like any diff, with every text stop's
    /// card left out.
    pub(super) fn slide_rows(
        &self,
        session: &Session,
        rows: Vec<DiffRow>,
        copy: Vec<RowCopy>,
    ) -> (Vec<DiffRow>, Vec<RowCopy>) {
        if self.active_walkthrough(session).is_none() {
            return (rows, copy);
        }
        if matches!(self.slide, Some(Slide::Summary)) {
            return self.summary_rows(session);
        }
        let text_stop = |index: usize| session.comments.get(index).is_some_and(is_text_stop);
        let on_text_stop = match &self.slide {
            Some(Slide::Stop(_)) | None => self
                .slide_primary(session)
                .filter(|primary| text_stop(*primary)),
            Some(Slide::AdHoc(_) | Slide::Summary) => None,
        };
        if let Some(primary) = on_text_stop {
            return Self::text_stop_rows(session, primary, rows, copy);
        }
        rows.into_iter()
            .zip(copy)
            .filter(
                |(row, _)| !matches!(row, DiffRow::Comment { comment, .. } if text_stop(*comment)),
            )
            .unzip()
    }

    /// The walkthrough's own summary as the slide on screen: one card and no
    /// code rows.
    fn summary_rows(&self, session: &Session) -> (Vec<DiffRow>, Vec<RowCopy>) {
        let Some(summary) = self
            .active_walkthrough(session)
            .and_then(|walkthrough| walkthrough.summary.as_deref())
        else {
            return (Vec::new(), Vec::new());
        };
        let key = self
            .active_walkthrough(session)
            .map(|walkthrough| summary_figure_key(&walkthrough.id))
            .unwrap_or_default();
        let blocks = blocks_of(&self.figures, &key);
        let lines = summary_display(summary, self.wrap_width, None, blocks);
        let rows = (0..lines.len())
            .map(|line| DiffRow::Summary { line })
            .collect();
        let copy = lines
            .iter()
            .map(|line| super::rows::row_copy_for(line, "Summary", &key))
            .collect();
        (rows, copy)
    }

    /// A text stop's slide: its own card and the open composer, with none of
    /// the file's code.
    fn text_stop_rows(
        session: &Session,
        primary: usize,
        rows: Vec<DiffRow>,
        copy: Vec<RowCopy>,
    ) -> (Vec<DiffRow>, Vec<RowCopy>) {
        let held: HashSet<usize> = slide_comments(session, primary).into_iter().collect();
        rows.into_iter()
            .zip(copy)
            .filter(|(row, _)| match row {
                DiffRow::Comment { comment, .. } => held.contains(comment),
                DiffRow::Composer { .. } => true,
                _ => false,
            })
            .unzip()
    }
}

/// The model file a stop's comment is anchored to, when the diff carries it.
/// A stop pointing outside the diff addresses no file.
pub(super) fn stop_file_index(model: &DiffModel, session: &Session, id: &str) -> Option<usize> {
    let path = &session.comment(id)?.anchor.file;
    model.files.iter().position(|file| file.path == *path)
}

/// Rows the sidebar reserves before a stop's own row: 1 when the walkthrough
/// carries a summary (its own leading row), 0 otherwise.
pub(crate) fn stop_row_offset(walkthrough: &Walkthrough) -> usize {
    usize::from(walkthrough.summary.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stub_file(path: &str) -> FileDiff {
        FileDiff {
            path: path.to_owned(),
            old_path: None,
            status: diffler_core::model::FileStatus::Modified,
            binary: false,
            old_text: None,
            new_text: None,
            hunks: Vec::new(),
            hashes: diffler_core::model::HashCache::default(),
            blobs: diffler_core::model::BlobIds::default(),
        }
    }

    #[test]
    fn model_with_context_appends_missing_files_and_skips_a_path_already_in_the_diff() {
        let base = DiffModel {
            files: vec![stub_file("src/lib.rs")],
        };
        let extra = [stub_file("src/lib.rs"), stub_file("notes.txt")];
        let merged = DiffView::model_with_context(&base, &extra);
        let paths: Vec<&str> = merged.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["src/lib.rs", "notes.txt"]);
    }

    #[test]
    fn model_with_context_borrows_the_base_when_there_is_nothing_to_append() {
        let base = DiffModel {
            files: vec![stub_file("src/lib.rs")],
        };
        let merged = DiffView::model_with_context(&base, &[]);
        assert!(matches!(merged, Cow::Borrowed(_)));
    }
}
