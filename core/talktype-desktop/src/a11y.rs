//! Verified edits on X11 through AT-SPI (plan §4.5, X11 row): the focused
//! object is the editor, its Text interface is what is read back, and
//! EditableText does the deleting and inserting. Nothing here sends a key.
//!
//! Text counts as ours only where we put it. After every op of ours the sink
//! records where the text ended (caret, character count), and an erase or an
//! undo is allowed only if the editor still looks exactly like that record:
//! same object, same caret, same count, same text before the caret. AT-SPI has
//! no compare-and-set, so the application is also watched: every focus event
//! and every text change we did not cause moves a generation counter, and a
//! record from an earlier generation is refused. The window that is left is
//! the time between the last re-check and the mutation reaching the
//! application (milliseconds): a change made in it can't be seen.

use std::cell::Cell;
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

use atspi::events::{Event, ObjectEvents};
use atspi::proxy::{
    accessible::AccessibleProxy, application::ApplicationProxy, editable_text::EditableTextProxy,
    text::TextProxy,
};
use atspi::zbus::proxy::CacheProperties;
use atspi::{AccessibilityConnection, Interface, ObjectRefOwned, Operation, Role, State};
use futures_lite::{StreamExt as _, future::block_on};
use talktype_core::commands::is_grapheme_boundary_in_window;

/// The messages of plan §4.5.
pub const CHANGED: &str = "Can't erase here: the text changed";
pub const UNSUPPORTED: &str = talktype_engine::UNSUPPORTED;
/// An edit was sent and what happened to it is not known.
pub const UNCERTAIN: &str = "Can't tell whether it was erased: check the text";

/// One call to an application that may be busy or gone.
const CALL: Duration = Duration::from_millis(1500);
/// How long a typed or edited text may take to show up in the application.
const SETTLE: Duration = Duration::from_millis(1000);
/// How long one injected key may take to show up as a text change, before the
/// typing is no longer vouched for.
const KEY: Duration = Duration::from_millis(200);
/// How much text before the caret is read back to verify, at least.
const WINDOW: i32 = 4096;
/// Text read before an erased range, so that its first cluster is whole.
const CONTEXT: i32 = 256;
/// Text read after the caret, to see that an erase leaves no cluster in two.
const AFTER: i32 = 16;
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

/// A text change the focused object reported, in characters of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Change {
    insert: bool,
    at: i32,
    len: i32,
}

/// What the listener thread learns, for the thread that edits.
#[derive(Default)]
struct Shared {
    /// The objects seen so far, numbered from 1.
    // ponytail: grows by one entry per distinct focused widget; bound it if a
    // session ever runs for days.
    objects: Vec<Obj>,
    focused: Option<usize>,
    /// Moves on every focus event and every text change that was not ours.
    generation: u64,
    /// Changes of the focused object that no op of ours has claimed yet.
    changes: Vec<Change>,
    /// Per application (bus name): whether its offsets are validated.
    toolkits: HashMap<String, bool>,
}

impl Shared {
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

    /// Something other than us touched the focus or the text.
    fn moved(&mut self) {
        self.generation += 1;
        self.changes.clear();
    }

    fn focus(&mut self, object: Obj, on: bool) {
        if on {
            let token = self.token(object);
            self.focused = Some(token as usize - 1);
        } else if self.focused.is_some_and(|at| self.objects[at] == object) {
            self.focused = None;
        }
        self.moved();
    }

    fn is_focused(&self, object: &Obj) -> bool {
        self.focused.is_some_and(|at| self.objects[at] == *object)
    }
}

/// What the editor shows around the caret.
struct Snapshot {
    /// Up to the window's worth of characters before the caret.
    before: String,
    /// There is more text before `before`.
    truncated: bool,
    caret: i32,
    count: i32,
    selections: i32,
}

/// Where our text ends in an editor, as of our last op there.
struct Owned {
    object: Obj,
    generation: u64,
    caret: i32,
    count: i32,
    /// How many characters before the caret are ours, without a gap.
    chars: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct IbusPosition {
    pub token: u32,
    pub caret: i32,
    pub count: i32,
}

pub struct A11y {
    connection: AccessibilityConnection,
    shared: Arc<Mutex<Shared>>,
    owned: Option<Owned>,
    /// The typing in flight.
    typing: Option<Typing>,
}

/// Typing (or a line break) that is being claimed key by key: each injected
/// key must show up as exactly one inserted character, in order, before the
/// next key is sent.
struct Typing {
    object: Option<Obj>,
    generation: u64,
    /// Whether the field can be read, and whether its offsets are validated.
    field: Option<bool>,
    /// The inserts claimed so far, `total` of them wanted.
    claim: Claim,
    /// A key's change did not come in time, or was not exactly ours.
    broken: bool,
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

/// GTK 3 counts characters in code points, which is what the checks here
/// assume. Other toolkits count differently (Qt, UTF-16) or have not been
/// tried: they are read, never edited.
fn validated_toolkit(name: &str, version: &str) -> bool {
    name.eq_ignore_ascii_case("gtk") && version.split('.').next() == Some("3")
}

impl A11y {
    /// Connect to the accessibility bus and start following the focus and the
    /// text of the focused object.
    pub fn connect() -> Result<Self, String> {
        Self::connect_with_text_events(true)
    }

    pub fn connect_for_ibus() -> Result<Self, String> {
        Self::connect_with_text_events(false)
    }

    fn connect_with_text_events(watch_text: bool) -> Result<Self, String> {
        let connection = block_on(AccessibilityConnection::new()).map_err(text_error)?;
        block_on(connection.register_event::<atspi::events::object::StateChangedEvent>())
            .map_err(text_error)?;
        if watch_text {
            block_on(connection.register_event::<atspi::events::object::TextChangedEvent>())
                .map_err(text_error)?;
        }
        let shared = Arc::new(Mutex::new(Shared::default()));
        let (listener, state) = (connection.clone(), shared.clone());
        std::thread::spawn(move || {
            block_on(async {
                let mut events = std::pin::pin!(listener.event_stream());
                while let Some(event) = events.next().await {
                    let Ok(Event::Object(event)) = event else {
                        continue;
                    };
                    match event {
                        ObjectEvents::StateChanged(change) if change.state == State::Focused => {
                            if let Some(object) = Obj::new(&change.item) {
                                state.lock().unwrap().focus(object, change.enabled);
                            }
                        }
                        ObjectEvents::TextChanged(change) if watch_text => {
                            let Some(object) = Obj::new(&change.item) else {
                                continue;
                            };
                            let mut state = state.lock().unwrap();
                            if state.is_focused(&object) {
                                state.changes.push(Change {
                                    insert: change.operation == Operation::Insert,
                                    at: change.start_pos,
                                    len: change.length,
                                });
                            }
                        }
                        _ => {}
                    }
                }
            })
        });
        let this = Self {
            connection,
            shared,
            owned: None,
            typing: None,
        };
        this.refresh();
        Ok(this)
    }

    /// Some IBus GTK clients always report the caret as the selection anchor
    /// for widgets other than GtkTextView. Read the focused accessible's
    /// actual selection and verify that its text agrees with IBus.
    pub fn read_ibus_position(&self, before: &str, after: &str) -> Result<IbusPosition, String> {
        let token = self.focus();
        let object = self.object(token).ok_or(UNSUPPORTED)?;
        timed(async {
            self.check_field(&object, false).await?;
            let text = self.text(&object).await?;
            let left = i32::try_from(before.chars().count()).map_err(|_| UNSUPPORTED)?;
            let right = i32::try_from(after.chars().count()).map_err(|_| UNSUPPORTED)?;
            let snapshot = self.snapshot(&text, left).await?;
            let end = snapshot.caret.checked_add(right).ok_or(UNSUPPORTED)?;
            if snapshot.selections != 0 || snapshot.before != before || end > snapshot.count {
                return Err(CHANGED.into());
            }
            if right > 0
                && text
                    .get_text(snapshot.caret, end)
                    .await
                    .map_err(text_error)?
                    != after
            {
                return Err(CHANGED.into());
            }
            if text.caret_offset().await.map_err(text_error)? != snapshot.caret
                || text.get_n_selections().await.map_err(text_error)? != 0
                || self.object(token).is_none()
            {
                return Err(CHANGED.into());
            }
            Ok(IbusPosition {
                token,
                caret: snapshot.caret,
                count: snapshot.count,
            })
        })
    }

    /// The focused object's number, or 0 when none is known.
    pub fn focus(&self) -> u32 {
        let state = self.shared.lock().unwrap();
        state.focused.map_or(0, |at| at as u32 + 1)
    }

    /// Look for the focused object from the top, for when it was focused
    /// before this program was listening.
    pub fn refresh(&self) {
        if let Ok(Some(found)) = timed(self.find_focused()) {
            let mut state = self.shared.lock().unwrap();
            if !state.is_focused(&found) {
                state.focus(found, true);
            }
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

    /// The object behind `token`, if it is the one that has focus.
    fn object(&self, token: u32) -> Option<Obj> {
        let state = self.shared.lock().unwrap();
        let at = (token as usize).checked_sub(1)?;
        (state.focused == Some(at)).then(|| state.objects[at].clone())
    }

    /// The focused object must be a non-password text field (editable, when
    /// `editing`). Returns whether its toolkit is one whose offsets are
    /// validated; editing needs that.
    async fn check_field(&self, object: &Obj, editing: bool) -> Result<bool, String> {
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
        let validated = self.validated(&accessible).await;
        if editing && !validated {
            return Err(UNSUPPORTED.into());
        }
        let state = accessible.get_state().await.map_err(text_error)?;
        if !state.contains(State::Focused) || (editing && !state.contains(State::Editable)) {
            return Err(CHANGED.into());
        }
        Ok(validated)
    }

    /// Whether the application of `object` is a validated toolkit (cached).
    async fn validated(&self, object: &AccessibleProxy<'_>) -> bool {
        let Ok(app) = object.get_application().await else {
            return false;
        };
        let Some(app) = Obj::new(&app) else {
            return false;
        };
        if let Some(known) = self.shared.lock().unwrap().toolkits.get(&app.bus) {
            return *known;
        }
        let found = async {
            let proxy = ApplicationProxy::builder(self.connection.connection())
                .destination(app.bus.clone())
                .and_then(|b| b.path(app.path.clone()))
                .map_err(text_error)?
                .cache_properties(CacheProperties::No)
                .build()
                .await
                .map_err(text_error)?;
            let name = proxy.toolkit_name().await.map_err(text_error)?;
            let version = proxy.version().await.map_err(text_error)?;
            Ok::<_, String>(validated_toolkit(&name, &version))
        }
        .await
        .unwrap_or(false);
        self.shared.lock().unwrap().toolkits.insert(app.bus, found);
        found
    }

    /// `window` characters (at least) before the caret.
    async fn snapshot(&self, text: &TextProxy<'_>, window: i32) -> Result<Snapshot, String> {
        let caret = text.caret_offset().await.map_err(text_error)?;
        let count = text.character_count().await.map_err(text_error)?;
        let selections = text.get_n_selections().await.map_err(text_error)?;
        let start = (caret - window).max(0);
        let before = if caret > start {
            text.get_text(start, caret).await.map_err(text_error)?
        } else {
            String::new()
        };
        Ok(Snapshot {
            before,
            truncated: start > 0,
            caret,
            count,
            selections,
        })
    }

    /// Re-read until `done` says the editor looks as it should, or give up.
    async fn settled(
        &self,
        text: &TextProxy<'_>,
        window: i32,
        done: impl Fn(&Snapshot) -> bool,
    ) -> Result<Snapshot, String> {
        let start = Instant::now();
        loop {
            let seen = self.snapshot(text, window).await?;
            if done(&seen) {
                return Ok(seen);
            }
            if start.elapsed() > SETTLE {
                return Err(CHANGED.into());
            }
            async_io::Timer::after(Duration::from_millis(20)).await;
        }
    }

    /// Nothing but ours has happened to the focused object since `generation`.
    fn quiet(&self, object: &Obj, generation: u64) -> bool {
        let state = self.shared.lock().unwrap();
        state.generation == generation && state.changes.is_empty() && state.is_focused(object)
    }

    /// Typing (or a line break) into the object behind `token` is about to
    /// start. Whatever the focused object did since our last op was not ours.
    pub fn begin(&mut self, token: u32) {
        let generation = {
            let mut state = self.shared.lock().unwrap();
            if !state.changes.is_empty() {
                state.moved();
            }
            state.generation
        };
        let object = self.object(token);
        let field = object
            .as_ref()
            .and_then(|object| timed(self.check_field(object, false)).ok());
        self.typing = Some(Typing {
            object,
            generation,
            field,
            claim: Claim::new(true, 0, None),
            broken: false,
        });
    }

    /// One key has been sent: wait for the one character it types to show up
    /// in the field, before the next is sent. A change that arrives with no
    /// key in flight, or the wrong one, is not ours; a key that shows nothing
    /// in time (swallowed, or a field that does not say) ends the claiming,
    /// and the typing is not vouched for.
    pub fn keyed(&mut self) {
        let Some(typing) = self.typing.as_mut() else {
            return;
        };
        if typing.field != Some(true) || typing.broken {
            return;
        }
        typing.claim.total += 1;
        let start = Instant::now();
        loop {
            match typing.claim.poll(&self.shared, typing.generation) {
                Poll::Done => return,
                Poll::Pending if start.elapsed() <= KEY => sleep(Duration::from_millis(1)),
                Poll::Pending | Poll::Bad => {
                    typing.broken = true;
                    return;
                }
            }
        }
    }

    /// The longest tail of `ledger` that is ours and that the editor shows
    /// right before the caret, once `typed` (just typed) is in. Ours means
    /// the text of this op, every character of which was claimed in order by
    /// the key that typed it, and what came before it only if this op started
    /// exactly where our last one ended in the same editor. "" when it can't
    /// be shown: then nothing typed so far is erasable.
    pub fn read_back(&mut self, token: u32, ledger: &str, typed: &str) -> String {
        let (focused, typing) = (self.object(token), self.typing.take());
        let owned = self.owned.take();
        let Some(Typing {
            object: Some(object),
            generation,
            claim,
            broken,
            ..
        }) = typing
        else {
            return String::new();
        };
        let n = typed.chars().count() as i32;
        if n == 0 || focused.as_ref() != Some(&object) {
            return String::new();
        }
        let validated = match timed(self.check_field(&object, false)) {
            Ok(validated) => validated,
            Err(_) => return String::new(),
        };
        if validated && (broken || claim.total != n || claim.sum() != n) {
            self.shared.lock().unwrap().moved();
            return String::new();
        }
        let first = claim.seen.first().map(|change| change.at);
        let start = Instant::now();
        let seen = loop {
            let seen = timed(async {
                let text = self.text(&object).await?;
                self.snapshot(&text, WINDOW).await
            });
            let ready = seen.as_ref().is_ok_and(|seen| {
                tail_agrees(&seen.before, seen.truncated, typed)
                    && first.is_none_or(|at| seen.caret == at + n)
            });
            match seen {
                Ok(seen) if ready => break seen,
                _ if start.elapsed() > SETTLE => {
                    if validated {
                        self.shared.lock().unwrap().moved();
                    }
                    return String::new();
                }
                _ => sleep(Duration::from_millis(20)),
            }
        };
        // What of the ledger the editor shows before the caret.
        let mut chars = common_tail(ledger, &seen.before).chars().count();
        if validated {
            // Anything more that happened is not ours.
            if !self.quiet(&object, generation) {
                self.shared.lock().unwrap().moved();
                return String::new();
            }
            // Our text reaches back only as far as our records are unbroken.
            let first = first.unwrap_or(seen.caret - n);
            chars = match owned {
                Some(owned)
                    if owned.object == object
                        && owned.generation == generation
                        && owned.caret == first
                        && owned.count + n == seen.count =>
                {
                    chars.min(owned.chars + n as usize)
                }
                _ => chars.min(n as usize),
            };
            self.owned = Some(Owned {
                object,
                generation,
                caret: seen.caret,
                count: seen.count,
                chars,
            });
        }
        ledger
            .chars()
            .skip(ledger.chars().count() - chars)
            .collect()
    }

    /// Delete `expected`, which must be the text of ours right before the
    /// caret, with no selection and the same field in focus; then read back
    /// that exactly that much is gone.
    pub fn erase(&mut self, token: u32, expected: &str) -> Result<(), String> {
        let object = self.object(token).ok_or(CHANGED)?;
        let owned = self.owned.take();
        let n = expected.chars().count() as i32;
        let window = WINDOW.max(n + CONTEXT);
        let dispatched = Cell::new(false);
        let before = timed(async {
            // First, whether this is a field we edit at all.
            self.check_field(&object, true).await?;
            let owned = owned.as_ref().ok_or(CHANGED)?;
            let text = self.text(&object).await?;
            let editable = self.editable(&object).await?;
            let after = if owned.count > owned.caret {
                text.get_text(owned.caret, owned.count.min(owned.caret + AFTER))
                    .await
                    .map_err(text_error)?
            } else {
                String::new()
            };
            // The last look before the mutation.
            let before = self.snapshot(&text, window).await?;
            let cut = before.before.len().checked_sub(expected.len());
            let context = [before.before.as_str(), after.as_str()].concat();
            if owned.object != object
                || n as usize > owned.chars
                || before.selections != 0
                || before.caret != owned.caret
                || before.count != owned.count
                || before.caret < n
                || !tail_agrees(&before.before, before.truncated, expected)
                || !cut.is_some_and(|cut| {
                    is_grapheme_boundary_in_window(&context, before.truncated, cut)
                        && is_grapheme_boundary_in_window(
                            &context,
                            before.truncated,
                            before.before.len(),
                        )
                })
                || !self.quiet(&object, owned.generation)
            {
                return Err(CHANGED.into());
            }
            dispatched.set(true);
            if !editable
                .delete_text(before.caret - n, before.caret)
                .await
                .map_err(text_error)?
            {
                dispatched.set(false);
                return Err(CHANGED.into());
            }
            Ok(before)
        })
        .map_err(|e| self.failed(&dispatched, e))?;
        let owned = owned.expect("checked before the edit was sent");
        let kept = &before.before[..before.before.len() - expected.len()];
        let done = timed(async {
            let text = self.text(&object).await?;
            self.settled(&text, window, |after| {
                after.caret == before.caret - n
                    && after.count == before.count - n
                    && after.selections == 0
                    && tail_agrees(&after.before, after.truncated, kept)
            })
            .await
        });
        let mut claimed = Claim::new(false, n, Some((before.caret - n, before.caret)));
        if done.is_err() || !self.claim(&mut claimed, owned.generation) {
            return Err(self.failed(&Cell::new(true), UNCERTAIN.into()));
        }
        self.owned = Some(Owned {
            caret: before.caret - n,
            count: before.count - n,
            chars: owned.chars - n as usize,
            ..owned
        });
        Ok(())
    }

    /// Put `text` back where an erase took it from: nothing may have moved
    /// since, and `after` (the ledger then) must be right before the caret.
    pub fn reinsert(&mut self, token: u32, text: &str, after: &str) -> Result<(), String> {
        let object = self.object(token).ok_or(CHANGED)?;
        let owned = self.owned.take();
        let m = text.chars().count() as i32;
        let window = WINDOW.max(m + CONTEXT);
        let dispatched = Cell::new(false);
        let now = timed(async {
            self.check_field(&object, true).await?;
            let owned = owned.as_ref().ok_or(CHANGED)?;
            let proxy = self.text(&object).await?;
            let editable = self.editable(&object).await?;
            // The last look before the mutation.
            let now = self.snapshot(&proxy, window).await?;
            if owned.object != object
                || now.selections != 0
                || now.caret != owned.caret
                || now.count != owned.count
                || !tail_agrees(&now.before, now.truncated, after)
                || !self.quiet(&object, owned.generation)
            {
                return Err(CHANGED.into());
            }
            dispatched.set(true);
            if !editable
                // GTK 3 takes the length of the text in bytes.
                .insert_text(now.caret, text, text.len() as i32)
                .await
                .map_err(text_error)?
            {
                dispatched.set(false);
                return Err(CHANGED.into());
            }
            Ok(now)
        })
        .map_err(|e| self.failed(&dispatched, e))?;
        let owned = owned.expect("checked before the edit was sent");
        let wanted = [after, text].concat();
        let target = now.caret + m;
        let counted = timed(async {
            let proxy = self.text(&object).await?;
            self.settled(&proxy, window, |seen| {
                seen.count == now.count + m && seen.selections == 0
            })
            .await
        });
        // Every check comes before the caret is touched: the count, the
        // selection, the events, and the text where it was put.
        let mut claimed = Claim::new(true, m, Some((now.caret, now.caret)));
        if counted.is_err() || !self.claim(&mut claimed, owned.generation) {
            return Err(self.failed(&Cell::new(true), UNCERTAIN.into()));
        }
        let placed = timed(async {
            let proxy = self.text(&object).await?;
            let from = (target - window).max(0);
            let around = proxy.get_text(from, target).await.map_err(text_error)?;
            if !tail_agrees(&around, from > 0, &wanted) {
                return Err(CHANGED.into());
            }
            let caret = proxy.caret_offset().await.map_err(text_error)?;
            // Some toolkits leave the caret before inserted text, where the
            // insert was made: only then is it moved. Anywhere else, the user
            // put it there.
            if caret == now.caret {
                proxy.set_caret_offset(target).await.map_err(text_error)?;
                self.settled(&proxy, window, |seen| {
                    seen.caret == target && seen.count == now.count + m && seen.selections == 0
                })
                .await?;
            }
            Ok(caret == now.caret || caret == target)
        });
        let Ok(at_the_end) = placed else {
            return Err(self.failed(&Cell::new(true), UNCERTAIN.into()));
        };
        // Put back and verified. If the caret is somewhere else now, it stays
        // there, and nothing is ours to erase from there.
        self.owned = at_the_end.then_some(Owned {
            caret: target,
            count: now.count + m,
            chars: owned.chars + m as usize,
            ..owned
        });
        Ok(())
    }

    /// Wait for the events of our own edit, and for nothing else.
    fn claim(&self, claim: &mut Claim, generation: u64) -> bool {
        let start = Instant::now();
        loop {
            match claim.poll(&self.shared, generation) {
                Poll::Done => return self.shared.lock().unwrap().changes.is_empty(),
                Poll::Bad => return false,
                Poll::Pending if start.elapsed() > SETTLE => {
                    self.shared.lock().unwrap().moved();
                    return false;
                }
                Poll::Pending => sleep(Duration::from_millis(20)),
            }
        }
    }

    /// An edit did not go through. After it was sent, its outcome is not
    /// known; either way nothing recorded about the editor is good any more.
    fn failed(&mut self, sent: &Cell<bool>, reason: String) -> String {
        self.owned = None;
        self.shared.lock().unwrap().moved();
        if sent.get() { UNCERTAIN.into() } else { reason }
    }
}

enum Poll {
    Pending,
    Done,
    /// A change that is not ours, or a focus event.
    Bad,
}

/// The change events one op of ours is going to cause.
struct Claim {
    insert: bool,
    total: i32,
    /// Deletes: the range they lie in. Inserts: where the first one is.
    range: Option<(i32, i32)>,
    seen: Vec<Change>,
}

impl Claim {
    fn new(insert: bool, total: i32, range: Option<(i32, i32)>) -> Self {
        Self {
            insert,
            total,
            range,
            seen: Vec::new(),
        }
    }

    /// The characters seen so far.
    fn sum(&self) -> i32 {
        self.seen.iter().map(|change| change.len).sum()
    }

    fn poll(&mut self, shared: &Mutex<Shared>, generation: u64) -> Poll {
        let mut state = shared.lock().unwrap();
        if state.generation != generation {
            return Poll::Bad;
        }
        self.seen.append(&mut state.changes);
        let sum = self.sum();
        let inside = |change: &Change| match (self.insert, self.range) {
            (true, Some((at, _))) => self.seen.first().is_none_or(|first| first.at == at),
            (false, Some((from, to))) => change.at >= from && change.at + change.len <= to,
            _ => true,
        };
        let joined = self
            .seen
            .windows(2)
            .all(|pair| !self.insert || pair[1].at == pair[0].at + pair[0].len);
        if self
            .seen
            .iter()
            .any(|change| change.insert != self.insert || change.len <= 0 || !inside(change))
            || !joined
            || sum > self.total
        {
            state.moved();
            return Poll::Bad;
        }
        if sum == self.total {
            Poll::Done
        } else {
            Poll::Pending
        }
    }
}

/// Whether the text before the caret, as read (`seen`, which has everything
/// before the caret unless `truncated`), ends with `expected`, even if that
/// is longer than what was read: then what was read must be its end.
fn tail_agrees(seen: &str, truncated: bool, expected: &str) -> bool {
    if expected.chars().count() <= seen.chars().count() {
        seen.ends_with(expected)
    } else {
        truncated && expected.ends_with(seen)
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
    }

    #[test]
    fn a_tail_longer_than_the_window_agrees_by_its_end() {
        // Read in full: the expected text must be right there.
        assert!(tail_agrees("xx abc", false, "abc"));
        assert!(!tail_agrees("bc", false, "abc"));
        // Read through a window that cuts it: only the end can be compared,
        // and only when the window is a cut (not the start of the text).
        assert!(tail_agrees("bc", true, "abc"));
        assert!(!tail_agrees("xc", true, "abc"));
        // Wide characters count once.
        assert!(tail_agrees("😀b", true, "a😀b"));
    }

    #[test]
    fn only_gtk_3_is_trusted_with_offsets() {
        assert!(validated_toolkit("gtk", "3.24.41"));
        assert!(validated_toolkit("GTK", "3.0"));
        assert!(!validated_toolkit("GTK", "4.14.5"));
        assert!(!validated_toolkit("Qt", "5.15.13"));
        assert!(!validated_toolkit("gtk", ""));
        assert!(!validated_toolkit("", "3.24"));
    }

    fn change(insert: bool, at: i32, len: i32) -> Change {
        Change { insert, at, len }
    }

    /// What `Claim` says about changes that arrive for one op of ours.
    fn verdict(mut claim: Claim, changes: &[Change], generation: u64) -> (bool, u64) {
        let shared = Mutex::new(Shared {
            generation: 7,
            changes: changes.to_vec(),
            ..Shared::default()
        });
        let done = matches!(claim.poll(&shared, generation), Poll::Done);
        let moved = shared.lock().unwrap().generation;
        (done, moved)
    }

    #[test]
    fn only_the_inserts_of_our_own_typing_are_claimed() {
        let typed = || Claim::new(true, 3, None);
        // Three characters, one by one, or all at once.
        assert_eq!(
            verdict(
                typed(),
                &[change(true, 5, 1), change(true, 6, 1), change(true, 7, 1)],
                7
            ),
            (true, 7)
        );
        assert_eq!(verdict(typed(), &[change(true, 5, 3)], 7), (true, 7));
        // Not yet all there: wait.
        assert_eq!(verdict(typed(), &[change(true, 5, 1)], 7), (false, 7));
        // A gap, a delete, more than typed, a focus event: not ours.
        for bad in [
            vec![change(true, 5, 1), change(true, 9, 2)],
            vec![change(false, 5, 1)],
            vec![change(true, 5, 4)],
            vec![change(true, 5, 1), change(false, 6, 1), change(true, 6, 1)],
        ] {
            assert_eq!(verdict(typed(), &bad, 7), (false, 8), "{bad:?}");
        }
        assert_eq!(verdict(typed(), &[change(true, 5, 3)], 6), (false, 7));
    }

    /// Keys are claimed one at a time: after each, its one character.
    #[test]
    fn each_injected_key_must_show_exactly_one_character_in_order() {
        let shared = Mutex::new(Shared {
            generation: 7,
            ..Shared::default()
        });
        let mut claim = Claim::new(true, 0, None);
        let mut key = |change: Option<Change>| {
            claim.total += 1;
            shared.lock().unwrap().changes.extend(change);
            matches!(claim.poll(&shared, 7), Poll::Done)
        };
        assert!(key(Some(change(true, 5, 1))));
        assert!(key(Some(change(true, 6, 1))));
        // The key whose character never came: pending, and the caller gives up.
        let shown = key(None);
        assert!(!shown);
        // Then a paste of the rest, later, is not ours: more than the keys
        // so far typed (the generation moves).
        shared.lock().unwrap().changes.push(change(true, 7, 4));
        assert!(matches!(claim.poll(&shared, 7), Poll::Bad));
        assert_eq!(shared.lock().unwrap().generation, 8);
    }

    #[test]
    fn an_erase_claims_deletes_inside_its_range_only() {
        let erased = || Claim::new(false, 4, Some((10, 14)));
        assert_eq!(verdict(erased(), &[change(false, 10, 4)], 7), (true, 7));
        assert_eq!(
            verdict(erased(), &[change(false, 10, 2), change(false, 10, 2)], 7),
            (true, 7)
        );
        // Outside the range, or an insert (a replacement).
        assert_eq!(verdict(erased(), &[change(false, 8, 4)], 7), (false, 8));
        assert_eq!(
            verdict(erased(), &[change(false, 10, 4), change(true, 10, 1)], 7),
            (false, 8)
        );
    }

    #[test]
    fn an_undo_claims_one_insert_at_the_caret() {
        let put_back = || Claim::new(true, 5, Some((20, 20)));
        assert_eq!(verdict(put_back(), &[change(true, 20, 5)], 7), (true, 7));
        assert_eq!(verdict(put_back(), &[change(true, 21, 5)], 7), (false, 8));
    }
}
