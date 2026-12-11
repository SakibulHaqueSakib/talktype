//! Verified edits on X11 through AT-SPI (plan §4.5, X11 row): the focused
//! object is the editor, its Text interface is what is read back, and
//! EditableText does the deleting and inserting. Nothing here sends a key.

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

use atspi::events::{Event, ObjectEvents};
use atspi::proxy::{
    accessible::AccessibleProxy, editable_text::EditableTextProxy, text::TextProxy,
};
use atspi::zbus::proxy::CacheProperties;
use atspi::{AccessibilityConnection, Interface, ObjectRefOwned, Role, State};
use futures_lite::{StreamExt as _, future::block_on};

/// The messages of plan §4.5.
pub const CHANGED: &str = "Can't erase here: the text changed";
pub const UNSUPPORTED: &str = "Can't erase in this app; use the app's Undo";

/// One call to an application that may be busy or gone.
const CALL: Duration = Duration::from_millis(1500);
/// How long a typed or edited text may take to show up in the application.
const SETTLE: Duration = Duration::from_millis(1000);
/// How much text before the caret is read back to verify: the ledger's tail.
const WINDOW: i32 = 4096;
/// Looking for the focused object stops here.
const MAX_NODES: usize = 3000;

/// An accessible object: where it lives on the accessibility bus.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Obj {
    bus: String,
    path: String,
}

impl Obj {
    fn new(reference: &ObjectRefOwned) -> Option<Self> {
        Some(Self {
            bus: reference.name()?.to_string(),
            path: reference.path().to_string(),
        })
    }
}

/// The objects seen so far, numbered from 1, and which one has focus.
// ponytail: grows by one entry per distinct focused widget; bound it if a
// session ever runs for days.
#[derive(Default)]
struct Focus {
    objects: Vec<Obj>,
    focused: Option<usize>,
}

impl Focus {
    fn token(&mut self, object: Obj) -> u32 {
        let at = self
            .objects
            .iter()
            .position(|o| *o == object)
            .unwrap_or_else(|| {
                self.objects.push(object);
                self.objects.len() - 1
            });
        at as u32 + 1
    }
}

/// What the editor shows around the caret.
struct Snapshot {
    /// Up to `WINDOW` characters before the caret.
    before: String,
    caret: i32,
    count: i32,
    selections: i32,
}

/// The text just before the caret as an erase left it, so that an undo can
/// check nothing has moved since. One for each erase that core can undo, the
/// last on top (core undoes in that order).
struct Erased {
    object: Obj,
    caret: i32,
    count: i32,
    before: String,
}

pub struct A11y {
    connection: AccessibilityConnection,
    focus: Arc<Mutex<Focus>>,
    erased: Vec<Erased>,
}

fn timed<T>(call: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    block_on(futures_lite::future::or(call, async {
        async_io::Timer::after(CALL).await;
        Err("the application did not answer".to_owned())
    }))
}

fn text_error(e: impl std::fmt::Display) -> String {
    e.to_string()
}

impl A11y {
    /// Connect to the accessibility bus and start following the focus.
    pub fn connect() -> Result<Self, String> {
        let connection = block_on(AccessibilityConnection::new()).map_err(text_error)?;
        block_on(connection.register_event::<atspi::events::object::StateChangedEvent>())
            .map_err(text_error)?;
        let focus = Arc::new(Mutex::new(Focus::default()));
        let (listener, shared) = (connection.clone(), focus.clone());
        std::thread::spawn(move || {
            block_on(async {
                let mut events = std::pin::pin!(listener.event_stream());
                while let Some(event) = events.next().await {
                    let Ok(Event::Object(ObjectEvents::StateChanged(change))) = event else {
                        continue;
                    };
                    if change.state != State::Focused {
                        continue;
                    }
                    let Some(object) = Obj::new(&change.item) else {
                        continue;
                    };
                    let mut focus = shared.lock().unwrap();
                    if change.enabled {
                        let token = focus.token(object);
                        focus.focused = Some(token as usize - 1);
                    } else if focus.focused.is_some_and(|at| focus.objects[at] == object) {
                        focus.focused = None;
                    }
                }
            })
        });
        let this = Self {
            connection,
            focus,
            erased: Vec::new(),
        };
        this.refresh();
        Ok(this)
    }

    /// The focused object's number, or 0 when none is known.
    pub fn focus(&self) -> u32 {
        let focus = self.focus.lock().unwrap();
        focus.focused.map_or(0, |at| at as u32 + 1)
    }

    /// Look for the focused object from the top, for when it was focused
    /// before this program was listening.
    pub fn refresh(&self) {
        if let Ok(Some(found)) = timed(self.find_focused()) {
            let mut focus = self.focus.lock().unwrap();
            let token = focus.token(found);
            focus.focused = Some(token as usize - 1);
        }
    }

    async fn find_focused(&self) -> Result<Option<Obj>, String> {
        let root = self
            .connection
            .root_accessible_on_registry()
            .await
            .map_err(text_error)?;
        let mut stack: Vec<ObjectRefOwned> = Vec::new();
        for app in root.get_children().await.map_err(text_error)? {
            let Ok(app) = self.accessible_ref(&app).await else {
                continue;
            };
            for window in app.get_children().await.unwrap_or_default() {
                let Ok(proxy) = self.accessible_ref(&window).await else {
                    continue;
                };
                if proxy
                    .get_state()
                    .await
                    .is_ok_and(|s| s.contains(State::Active))
                {
                    stack.push(window);
                }
            }
        }
        let mut seen = 0;
        while let Some(node) = stack.pop() {
            seen += 1;
            if seen > MAX_NODES {
                break;
            }
            let Ok(proxy) = self.accessible_ref(&node).await else {
                continue;
            };
            if proxy
                .get_state()
                .await
                .is_ok_and(|s| s.contains(State::Focused))
            {
                return Ok(Obj::new(&node));
            }
            stack.extend(proxy.get_children().await.unwrap_or_default());
        }
        Ok(None)
    }

    async fn accessible_ref(
        &self,
        reference: &ObjectRefOwned,
    ) -> Result<AccessibleProxy<'static>, String> {
        let object = Obj::new(reference).ok_or("no name")?;
        self.accessible(&object).await
    }

    async fn accessible(&self, object: &Obj) -> Result<AccessibleProxy<'static>, String> {
        AccessibleProxy::builder(self.connection.connection())
            .destination(object.bus.clone())
            .and_then(|b| b.path(object.path.clone()))
            .map_err(text_error)?
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .map_err(text_error)
    }

    async fn text(&self, object: &Obj) -> Result<TextProxy<'static>, String> {
        TextProxy::builder(self.connection.connection())
            .destination(object.bus.clone())
            .and_then(|b| b.path(object.path.clone()))
            .map_err(text_error)?
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .map_err(text_error)
    }

    async fn editable(&self, object: &Obj) -> Result<EditableTextProxy<'static>, String> {
        EditableTextProxy::builder(self.connection.connection())
            .destination(object.bus.clone())
            .and_then(|b| b.path(object.path.clone()))
            .map_err(text_error)?
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .map_err(text_error)
    }

    fn object(&self, token: u32) -> Option<Obj> {
        let focus = self.focus.lock().unwrap();
        // The editor is the object that has focus, and still does.
        let at = (token as usize).checked_sub(1)?;
        (focus.focused == Some(at)).then(|| focus.objects[at].clone())
    }

    /// The focused object must be an editable, non-password text field.
    async fn check_field(&self, object: &Obj, editing: bool) -> Result<(), String> {
        let accessible = self.accessible(object).await?;
        let interfaces = accessible.get_interfaces().await.map_err(text_error)?;
        if !interfaces.contains(Interface::Text)
            || (editing && !interfaces.contains(Interface::EditableText))
        {
            return Err(UNSUPPORTED.into());
        }
        if accessible.get_role().await.map_err(text_error)? == Role::PasswordText {
            return Err(UNSUPPORTED.into());
        }
        let state = accessible.get_state().await.map_err(text_error)?;
        if !state.contains(State::Focused) || (editing && !state.contains(State::Editable)) {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    async fn snapshot(&self, text: &TextProxy<'_>) -> Result<Snapshot, String> {
        let caret = text.caret_offset().await.map_err(text_error)?;
        let count = text.character_count().await.map_err(text_error)?;
        let selections = text.get_n_selections().await.map_err(text_error)?;
        let start = (caret - WINDOW).max(0);
        let before = if caret > start {
            text.get_text(start, caret).await.map_err(text_error)?
        } else {
            String::new()
        };
        Ok(Snapshot {
            before,
            caret,
            count,
            selections,
        })
    }

    /// The longest tail of `ledger` that the editor shows right before the
    /// caret, once at least `cover` bytes of it do (or after a second).
    /// Reading it back is what makes typed text erasable.
    pub fn read_back(&mut self, token: u32, ledger: &str, cover: usize) -> String {
        let Some(object) = self.object(token) else {
            return String::new();
        };
        let start = Instant::now();
        loop {
            let tail = timed(async {
                self.check_field(&object, false).await?;
                let text = self.text(&object).await?;
                let seen = self.snapshot(&text).await?;
                Ok(common_tail(ledger, &seen.before))
            });
            // A field that can't be read is not worth waiting for.
            if tail.as_ref().is_err_and(|e| e == UNSUPPORTED) {
                return String::new();
            }
            let tail = tail.unwrap_or_default();
            if tail.len() >= cover.min(ledger.len()) || start.elapsed() > SETTLE {
                return tail;
            }
            sleep(Duration::from_millis(20));
        }
    }

    /// Delete `expected`, which must be the text right before the caret, with
    /// no selection and the same field in focus; then read back that exactly
    /// that much is gone.
    pub fn erase(&mut self, token: u32, expected: &str) -> Result<(), String> {
        let object = self.object(token).ok_or(UNSUPPORTED)?;
        let erased = timed(async {
            self.check_field(&object, true).await?;
            let text = self.text(&object).await?;
            let before = self.snapshot(&text).await?;
            let n = expected.chars().count() as i32;
            if before.selections != 0 || n > before.caret || !before.before.ends_with(expected) {
                return Err(CHANGED.into());
            }
            let editable = self.editable(&object).await?;
            if !editable
                .delete_text(before.caret - n, before.caret)
                .await
                .map_err(text_error)?
            {
                return Err(CHANGED.into());
            }
            let kept = &before.before[..before.before.len() - expected.len()];
            self.settled(&text, |after| {
                after.caret == before.caret - n
                    && after.count == before.count - n
                    && after.selections == 0
                    && after.before.ends_with(kept)
            })
            .await
        });
        let after = erased?;
        // Core undoes a removed line break by typing nothing back.
        if !expected.chars().all(|c| c == '\n') {
            // ponytail: entries core forgot stay below the top until the cap.
            if self.erased.len() >= 64 {
                self.erased.remove(0);
            }
            self.erased.push(Erased {
                object,
                caret: after.caret,
                count: after.count,
                before: after.before,
            });
        }
        Ok(())
    }

    /// Put `text` back where an erase took it from: nothing may have moved
    /// since, and `after` (the ledger then) must be right before the caret.
    pub fn reinsert(&mut self, token: u32, text: &str, after: &str) -> Result<(), String> {
        let object = self.object(token).ok_or(UNSUPPORTED)?;
        let erased = self.erased.last().ok_or(CHANGED)?;
        if erased.object != object {
            return Err(CHANGED.into());
        }
        let done = timed(async {
            self.check_field(&object, true).await?;
            let proxy = self.text(&object).await?;
            let now = self.snapshot(&proxy).await?;
            if now.selections != 0
                || now.caret != erased.caret
                || now.count != erased.count
                || now.before != erased.before
                || !now.before.ends_with(after_tail(after, &now.before))
            {
                return Err(CHANGED.into());
            }
            let m = text.chars().count() as i32;
            let editable = self.editable(&object).await?;
            // Toolkits differ on whether `length` counts bytes or characters;
            // -1 means all, in every one that has an opinion.
            if !editable
                .insert_text(now.caret, text, -1)
                .await
                .map_err(text_error)?
            {
                return Err(CHANGED.into());
            }
            let wanted = [erased.before.as_str(), text].concat();
            let done = self
                .settled(&proxy, |seen| {
                    seen.count == now.count + m
                        && seen.selections == 0
                        && seen.before.ends_with(&wanted)
                })
                .await;
            if done.is_ok() {
                return Ok(());
            }
            // Some toolkits leave the caret before inserted text.
            let _ = proxy.set_caret_offset(now.caret + m).await;
            self.settled(&proxy, |seen| {
                seen.caret == now.caret + m
                    && seen.count == now.count + m
                    && seen.selections == 0
                    && seen.before.ends_with(&wanted)
            })
            .await
            .map(drop)
        });
        if done.is_ok() {
            self.erased.pop();
        }
        done
    }

    /// Re-read until `done` says the editor looks as it should, or give up.
    async fn settled(
        &self,
        text: &TextProxy<'_>,
        done: impl Fn(&Snapshot) -> bool,
    ) -> Result<Snapshot, String> {
        let start = Instant::now();
        loop {
            let seen = self.snapshot(text).await?;
            if done(&seen) {
                return Ok(seen);
            }
            if start.elapsed() > SETTLE {
                return Err(CHANGED.into());
            }
            async_io::Timer::after(Duration::from_millis(20)).await;
        }
    }
}

/// The longest tail of `ledger`, whole characters, that `seen` ends with.
fn common_tail(ledger: &str, seen: &str) -> String {
    let same = ledger
        .chars()
        .rev()
        .zip(seen.chars().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let skip = ledger.chars().count() - same;
    ledger.chars().skip(skip).collect()
}

/// The end of `after` that fits in the window `seen` was read with.
fn after_tail<'a>(after: &'a str, seen: &str) -> &'a str {
    let keep = seen.chars().count();
    let skip = after.chars().count().saturating_sub(keep);
    let at = after
        .char_indices()
        .nth(skip)
        .map_or(after.len(), |(at, _)| at);
    &after[at..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tail_read_back_is_what_both_end_with() {
        assert_eq!(common_tail("Hello world", "xx Hello world"), "Hello world");
        assert_eq!(common_tail("Hello world", "ello world"), "ello world");
        assert_eq!(common_tail("Hello world", "Hello worle"), "");
        assert_eq!(common_tail("আমি ব্যবহার", "ব্যবহার"), "ব্যবহার");
        assert_eq!(common_tail("a", ""), "");
        assert_eq!(after_tail("abcdef", "xyz"), "def");
        assert_eq!(after_tail("ab", "xyz"), "ab");
    }
}
