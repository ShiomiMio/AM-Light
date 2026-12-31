//! What assistive technology such as Narrator and NVDA gets to know about a window.
//!
//! Everything in a window is drawn by hand, so Windows knows nothing of its parts. The interface
//! publishes a [`Tree`] of what the last frame showed. UI Automation reads it from threads of its
//! own and never touches the interface; what it asks for waits as a [`Request`] until the window
//! carries it out like a key press. Nothing here runs, and `uiautomationcore.dll` is not even
//! loaded, before a program asks for the window's elements (`WM_GETOBJECT`).
use std::collections::HashMap;

/// Posted to a window whose provider was asked for something, or needs a fresh tree.
pub const WM_APP_ACCESSIBILITY: u32 = 0x803B;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    #[default]
    Group,
    Window,
    Dialog,
    Menu,
    List,
    ToolBar,
    Button,
    Link,
    CheckBox,
    Tab,
    ListItem,
    MenuItem,
    Slider,
    Edit,
    Text,
    Heading,
    Document,
}

/// Part of the window a screen reader can jump to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Landmark {
    Main,
    Navigation,
    Search,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bounds {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Bounds {
    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Range {
    pub value: f64,
    pub min: f64,
    pub max: f64,
    pub step: f64,
}

/// Position of a scrolling part, in percent, and how much of it is in view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scroll {
    pub at: f64,
    pub view: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Node {
    /// Stays the same from frame to frame for the same thing.
    pub id: u64,
    pub role: Role,
    pub name: String,
    /// Text of a field or document, or the value of a slider in words.
    pub value: Option<String>,
    /// What else there is to say, read after a pause.
    pub help: String,
    /// Keyboard shortcut.
    pub keys: String,
    /// In DIP from the upper left corner of the window.
    pub rect: Bounds,
    pub disabled: bool,
    pub focusable: bool,
    /// Whether it does something when it is pressed.
    pub press: bool,
    pub toggled: Option<bool>,
    pub selected: Option<bool>,
    pub expanded: Option<bool>,
    pub range: Option<Range>,
    pub scroll: Option<Scroll>,
    pub landmark: Option<Landmark>,
    /// 1 to 9 for headings.
    pub level: u8,
    /// `(place, count)` among its siblings, where all of them are known.
    pub place: Option<(u32, u32)>,
    pub secret: bool,
    /// State of a song, such as "now playing".
    pub status: String,
}

/// The elements of a window. The first is the window itself.
#[derive(Clone, Debug, Default)]
pub struct Tree {
    nodes: Vec<Node>,
    parents: Vec<usize>,
    children: Vec<Vec<usize>>,
    by_id: HashMap<u64, usize>,
    focus: usize,
    /// Pixels per DIP.
    pub scale: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Parent,
    First,
    Last,
    Next,
    Previous,
}

impl Tree {
    pub fn new(window: Node, scale: f32) -> Self {
        let mut tree = Self {
            scale,
            ..Self::default()
        };
        tree.insert(window, 0);
        tree
    }

    /// Adds `node` as the last child of `parent` and returns its place.
    pub fn add(&mut self, parent: usize, node: Node) -> usize {
        let at = self.insert(node, parent);
        if let Some(siblings) = self.children.get_mut(parent) {
            siblings.push(at);
        }
        at
    }

    fn insert(&mut self, mut node: Node, parent: usize) -> usize {
        let at = self.nodes.len();
        // The same button may be on the screen twice.
        while self.by_id.contains_key(&node.id) {
            node.id = node.id.rotate_left(7).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        }
        self.by_id.insert(node.id, at);
        self.nodes.push(node);
        self.parents.push(parent);
        self.children.push(Vec::new());
        at
    }

    pub fn set_focus(&mut self, at: usize) {
        self.focus = at;
    }

    pub fn focused(&self) -> Option<&Node> {
        self.nodes.get(self.focus)
    }

    pub fn node(&self, id: u64) -> Option<&Node> {
        self.nodes.get(*self.by_id.get(&id)?)
    }

    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    pub fn step(&self, id: u64, step: Step) -> Option<&Node> {
        let at = *self.by_id.get(&id)?;
        let parent = self.parents[at];
        let sibling = |by: isize| {
            if at == 0 {
                return None;
            }
            let row = self.children.get(parent)?;
            let i = row.iter().position(|&c| c == at)?;
            row.get(i.checked_add_signed(by)?).copied()
        };
        let to = match step {
            Step::Parent => (at != 0).then_some(parent),
            Step::First => self.children[at].first().copied(),
            Step::Last => self.children[at].last().copied(),
            Step::Next => sibling(1),
            Step::Previous => sibling(-1),
        };
        self.nodes.get(to?)
    }

    /// The innermost element at a point, the window itself where there is none.
    pub fn at_point(&self, x: f32, y: f32) -> Option<&Node> {
        let mut at = 0;
        loop {
            let inside = self.children[at].iter().rev().find(|&&c| {
                self.nodes[c].rect.contains(x, y)
                    || self.children[c].iter().any(|&n| self.nodes[n].rect.contains(x, y))
            });
            match inside {
                Some(&c) => at = c,
                None => return self.nodes.get(at),
            }
        }
    }

    fn same_elements(&self, other: &Tree) -> bool {
        self.nodes.len() == other.nodes.len()
            && self.nodes.iter().zip(&other.nodes).all(|(a, b)| a.id == b.id)
    }

    fn same(&self, other: &Tree) -> bool {
        self.focus == other.focus && self.scale == other.scale && self.nodes == other.nodes
    }

    /// The tree as indented text, for looking at it.
    #[cfg(test)]
    pub fn dump(&self) -> String {
        fn walk(tree: &Tree, at: usize, depth: usize, out: &mut String) {
            use std::fmt::Write;
            let n = &tree.nodes[at];
            let _ = write!(out, "{}{:?} \"{}\"", "  ".repeat(depth), n.role, n.name);
            if let Some(v) = &n.value {
                let _ = write!(out, " value=\"{}\"", v.replace('\n', " / "));
            }
            for (what, text) in [("help", &n.help), ("keys", &n.keys), ("status", &n.status)] {
                if !text.is_empty() {
                    let _ = write!(out, " {what}=\"{text}\"");
                }
            }
            for (what, state) in
                [("on", n.toggled), ("selected", n.selected), ("expanded", n.expanded)]
            {
                if let Some(s) = state {
                    let _ = write!(out, " {what}={s}");
                }
            }
            if let Some(r) = n.range {
                let _ = write!(out, " range={:.2} in {:.0}..{:.0}", r.value, r.min, r.max);
            }
            if let Some((i, n)) = n.place {
                let _ = write!(out, " {i}/{n}");
            }
            if n.level > 0 {
                let _ = write!(out, " level={}", n.level);
            }
            if n.disabled {
                out.push_str(" disabled");
            }
            if at == tree.focus {
                out.push_str(" <focus>");
            }
            let r = n.rect;
            let _ = writeln!(out, " [{:.0},{:.0} {:.0}x{:.0}]", r.x, r.y, r.w, r.h);
            for &c in &tree.children[at] {
                walk(tree, c, depth + 1, out);
            }
        }
        let mut out = String::new();
        walk(self, 0, 0, &mut out);
        out
    }
}

/// Something a screen reader asks the window to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    Press(u64),
    Focus(u64),
    SetNumber(u64, f64),
    SetText(u64, String),
    /// Moves a scrolling part by this many of its own heights.
    ScrollBy(u64, f64),
    /// Moves it to this percentage of its way.
    ScrollTo(u64, f64),
}

impl Request {
    /// The element it is about.
    pub fn id(&self) -> u64 {
        match self {
            Self::Press(id) | Self::Focus(id) | Self::SetText(id, _) => *id,
            Self::SetNumber(id, _) | Self::ScrollBy(id, _) | Self::ScrollTo(id, _) => *id,
        }
    }
}

/// How an announcement treats what is being read at the time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Voice {
    /// Waits for its turn; an older one of the same kind that has not been read is dropped.
    Polite,
    /// Trouble: read as soon as possible.
    Urgent,
}

pub use provider::*;

// Constants and methods keep the names they have in Windows.
#[allow(non_upper_case_globals, non_snake_case)]
mod provider {
    use super::*;
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::mem::ManuallyDrop;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Condvar, Mutex, OnceLock};
    use std::time::Duration;
    use windows::core::{
        implement, interface, s, w, ComObject, ComObjectInterface, IUnknown, IUnknownImpl,
        IUnknown_Vtbl, Interface, Result, BOOL, BSTR, HRESULT, PCWSTR,
    };
    use windows::Win32::Foundation::{
        E_FAIL, E_INVALIDARG, E_POINTER, HWND, LPARAM, LRESULT, POINT, S_OK, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::System::Com::SAFEARRAY;
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayPutElement};
    use windows::Win32::System::SystemInformation::GetTickCount64;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::System::Variant::{VARIANT, VT_I4};
    use windows::Win32::UI::Accessibility::*;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, IsIconic, IsWindowVisible, KillTimer, PostMessageW, SetTimer,
    };

    /// `lParam` of `WM_GETOBJECT` that asks for a UI Automation provider.
    const ROOT_OBJECT: i32 = -25;
    /// First number of a runtime ID that Windows completes with that of the window.
    const APPEND_RUNTIME_ID: i32 = 3;
    const NOT_AVAILABLE: HRESULT = HRESULT(0x8004_0201_u32 as i32);
    const NOT_ENABLED: HRESULT = HRESULT(0x8004_0200_u32 as i32);
    /// A program that asked once and never again does not cost anything after this time.
    const FORGET_MS: u64 = 120_000;
    /// How long a question may wait for the first tree.
    const FIRST_TREE: Duration = Duration::from_millis(300);
    const STRUCTURE_EVERY_MS: u64 = 400;
    /// Timer of a window for elements that changed too soon after the last time.
    const STRUCTURE_TIMER: usize = 0xA11;
    const VALUE_EVERY_MS: u64 = 300;

    type Provider = *mut c_void;

    /// The functions used from `uiautomationcore.dll`.
    struct Api {
        return_provider: unsafe extern "system" fn(HWND, WPARAM, LPARAM, Provider) -> LRESULT,
        host_provider: unsafe extern "system" fn(HWND, *mut Provider) -> HRESULT,
        clients_listening: unsafe extern "system" fn() -> BOOL,
        raise_event: unsafe extern "system" fn(Provider, UIA_EVENT_ID) -> HRESULT,
        raise_property: unsafe extern "system" fn(
            Provider,
            UIA_PROPERTY_ID,
            ManuallyDrop<VARIANT>,
            ManuallyDrop<VARIANT>,
        ) -> HRESULT,
        raise_structure:
            unsafe extern "system" fn(Provider, StructureChangeType, *mut i32, i32) -> HRESULT,
        /// Windows 10 1709 and later.
        raise_notification: Option<
            unsafe extern "system" fn(
                Provider,
                NotificationKind,
                NotificationProcessing,
                ManuallyDrop<BSTR>,
                ManuallyDrop<BSTR>,
            ) -> HRESULT,
        >,
        disconnect: Option<unsafe extern "system" fn(Provider) -> HRESULT>,
    }

    fn api() -> Option<&'static Api> {
        static API: OnceLock<Option<Api>> = OnceLock::new();
        API.get_or_init(|| unsafe {
            let dll = LoadLibraryExW(
                w!("uiautomationcore.dll"),
                None,
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
            .ok()?;
            macro_rules! find {
                ($name:literal) => {
                    GetProcAddress(dll, s!($name)).map(|f| std::mem::transmute(f))
                };
            }
            Some(Api {
                return_provider: find!("UiaReturnRawElementProvider")?,
                host_provider: find!("UiaHostProviderFromHwnd")?,
                clients_listening: find!("UiaClientsAreListening")?,
                raise_event: find!("UiaRaiseAutomationEvent")?,
                raise_property: find!("UiaRaiseAutomationPropertyChangedEvent")?,
                raise_structure: find!("UiaRaiseStructureChangedEvent")?,
                raise_notification: find!("UiaRaiseNotificationEvent"),
                disconnect: find!("UiaDisconnectProvider"),
            })
        })
        .as_ref()
    }

    /// Set once any window has been asked for its elements.
    static IN_USE: AtomicBool = AtomicBool::new(false);
    static LAST_KEY: AtomicU64 = AtomicU64::new(0);

    fn now_ms() -> u64 {
        unsafe { GetTickCount64() }
    }

    #[derive(Default)]
    struct Shown {
        tree: Arc<Tree>,
        /// A frame has been published, or was waited for in vain.
        ready: bool,
        gone: bool,
    }

    /// What the window and the threads of UI Automation share.
    pub(super) struct Shared {
        hwnd: isize,
        ui_thread: u32,
        shown: Mutex<Shown>,
        first: Condvar,
        requests: Mutex<Vec<Request>>,
        last_call: AtomicU64,
        /// Somebody waits for a tree that is not there or out of date.
        wants_frame: AtomicBool,
    }

    impl Shared {
        fn new(hwnd: isize) -> Self {
            Self {
                hwnd,
                ui_thread: unsafe { GetCurrentThreadId() },
                shown: Mutex::default(),
                first: Condvar::new(),
                requests: Mutex::default(),
                last_call: AtomicU64::new(now_ms()),
                wants_frame: AtomicBool::new(true),
            }
        }

        fn lock(&self) -> std::sync::MutexGuard<'_, Shown> {
            self.shown.lock().unwrap_or_else(|e| e.into_inner())
        }

        fn wake_window(&self) {
            if self.hwnd != 0 {
                unsafe {
                    let hwnd = HWND(self.hwnd as *mut c_void);
                    let _ = PostMessageW(Some(hwnd), WM_APP_ACCESSIBILITY, WPARAM(0), LPARAM(0));
                }
            }
        }

        /// Whether the keyboard goes to this window.
        fn is_in_front(&self) -> bool {
            self.hwnd == unsafe { GetForegroundWindow() }.0 as isize
        }

        /// Upper left corner of the window's contents on the screen, in pixels.
        fn origin(&self) -> POINT {
            let mut origin = POINT::default();
            let _ = unsafe { ClientToScreen(HWND(self.hwnd as *mut c_void), &mut origin) };
            origin
        }

        /// The current tree. Every call of a provider comes through here.
        fn tree(&self) -> Result<Arc<Tree>> {
            let now = now_ms();
            if now.saturating_sub(self.last_call.swap(now, Ordering::Relaxed)) > FORGET_MS {
                self.wants_frame.store(true, Ordering::Relaxed);
                self.wake_window();
            }
            let mut shown = self.lock();
            // The window thread itself must never wait for a frame that only it can draw.
            if !shown.ready && unsafe { GetCurrentThreadId() } != self.ui_thread {
                (shown, _) = self
                    .first
                    .wait_timeout_while(shown, FIRST_TREE, |s| !s.ready && !s.gone)
                    .unwrap_or_else(|e| e.into_inner());
                shown.ready = true;
            }
            if shown.gone {
                return Err(NOT_AVAILABLE.into());
            }
            Ok(shown.tree.clone())
        }

        fn ask(&self, request: Request) {
            self.requests.lock().unwrap_or_else(|e| e.into_inner()).push(request);
            self.wake_window();
        }
    }

    // Four interfaces of UI Automation, written out because they may have to answer "there is
    // none": success and null. The ones of `windows` have no way to say so and leave the out
    // parameter as it was, which the caller may then take for an element. IDs and order of the
    // methods are those of UIAutomationCore.h.
    #[interface("d6dd68d1-86fd-4332-8666-9abedea2d24c")]
    unsafe trait ISimple: IUnknown {
        fn ProviderOptions(&self, out: *mut ProviderOptions) -> HRESULT;
        fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID, out: *mut Provider) -> HRESULT;
        fn GetPropertyValue(&self, id: UIA_PROPERTY_ID, out: *mut VARIANT) -> HRESULT;
        fn HostRawElementProvider(&self, out: *mut Provider) -> HRESULT;
    }

    #[interface("f7063da8-8359-439c-9297-bbc5299a7d87")]
    unsafe trait IFragment: IUnknown {
        fn Navigate(&self, way: NavigateDirection, out: *mut Provider) -> HRESULT;
        fn GetRuntimeId(&self, out: *mut *mut SAFEARRAY) -> HRESULT;
        fn BoundingRectangle(&self, out: *mut UiaRect) -> HRESULT;
        fn GetEmbeddedFragmentRoots(&self, out: *mut *mut SAFEARRAY) -> HRESULT;
        fn SetFocus(&self) -> HRESULT;
        fn FragmentRoot(&self, out: *mut Provider) -> HRESULT;
    }

    #[interface("620ce2a5-ab8f-40a9-86cb-de3c75599b58")]
    unsafe trait IRoot: IUnknown {
        fn ElementProviderFromPoint(&self, x: f64, y: f64, out: *mut Provider) -> HRESULT;
        fn GetFocus(&self, out: *mut Provider) -> HRESULT;
    }

    #[interface("2acad808-b2d4-452d-a407-91ff1ad167b2")]
    unsafe trait ISelectionItem: IUnknown {
        fn Select(&self) -> HRESULT;
        fn AddToSelection(&self) -> HRESULT;
        fn RemoveFromSelection(&self) -> HRESULT;
        fn IsSelected(&self, out: *mut BOOL) -> HRESULT;
        fn SelectionContainer(&self, out: *mut Provider) -> HRESULT;
    }

    /// Answers with a value, which is written only on success.
    unsafe fn put<T>(out: *mut T, value: Result<T>) -> HRESULT {
        match value {
            Ok(_) if out.is_null() => E_POINTER,
            Ok(value) => {
                out.write(value);
                S_OK
            }
            Err(e) => e.into(),
        }
    }

    /// Answers with an object that the caller has to release, or with null.
    unsafe fn hand_over<I: Interface>(out: *mut Provider, object: Result<Option<I>>) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        let (code, object) = match object {
            Ok(object) => (S_OK, object.map_or(std::ptr::null_mut(), I::into_raw)),
            Err(e) => (e.into(), std::ptr::null_mut()),
        };
        out.write(object);
        code
    }

    fn done(result: Result<()>) -> HRESULT {
        result.map_or_else(HRESULT::from, |()| S_OK)
    }

    fn int_array(values: &[i32]) -> Result<*mut SAFEARRAY> {
        unsafe {
            let array = SafeArrayCreateVector(VT_I4, 0, values.len() as u32);
            if array.is_null() {
                return Err(E_FAIL.into());
            }
            for (i, v) in values.iter().enumerate() {
                SafeArrayPutElement(array, &(i as i32), (v as *const i32).cast())?;
            }
            Ok(array)
        }
    }

    impl Role {
        fn control_type(self) -> UIA_CONTROLTYPE_ID {
            match self {
                Self::Group => UIA_GroupControlTypeId,
                Self::Window | Self::Dialog => UIA_WindowControlTypeId,
                Self::Menu => UIA_MenuControlTypeId,
                Self::List => UIA_ListControlTypeId,
                Self::ToolBar => UIA_ToolBarControlTypeId,
                Self::Button => UIA_ButtonControlTypeId,
                Self::Link => UIA_HyperlinkControlTypeId,
                Self::CheckBox => UIA_CheckBoxControlTypeId,
                Self::Tab => UIA_TabItemControlTypeId,
                Self::ListItem => UIA_ListItemControlTypeId,
                Self::MenuItem => UIA_MenuItemControlTypeId,
                Self::Slider => UIA_SliderControlTypeId,
                Self::Edit => UIA_EditControlTypeId,
                Self::Text | Self::Heading => UIA_TextControlTypeId,
                Self::Document => UIA_DocumentControlTypeId,
            }
        }
    }

    impl Node {
        fn has_pattern(&self, pattern: UIA_PATTERN_ID) -> bool {
            match pattern {
                UIA_InvokePatternId => {
                    self.press
                        && self.toggled.is_none()
                        && self.range.is_none()
                        && self.expanded.is_none()
                        && (self.selected.is_none() || self.role == Role::ListItem)
                }
                UIA_TogglePatternId => self.toggled.is_some(),
                UIA_SelectionItemPatternId => self.selected.is_some(),
                UIA_ExpandCollapsePatternId => self.expanded.is_some(),
                UIA_RangeValuePatternId => self.range.is_some(),
                UIA_ValuePatternId => self.value.is_some(),
                UIA_ScrollPatternId => self.scroll.is_some(),
                _ => false,
            }
        }

        fn property(&self, id: UIA_PROPERTY_ID) -> Option<VARIANT> {
            let text = |s: &str| (!s.is_empty()).then(|| VARIANT::from(s));
            Some(match id {
                UIA_ControlTypePropertyId => self.role.control_type().0.into(),
                UIA_NamePropertyId => return text(&self.name),
                UIA_HelpTextPropertyId => return text(&self.help),
                UIA_AcceleratorKeyPropertyId => return text(&self.keys),
                UIA_ItemStatusPropertyId => return text(&self.status),
                UIA_AutomationIdPropertyId => VARIANT::from(format!("{:x}", self.id).as_str()),
                UIA_FrameworkIdPropertyId => "AMLight".into(),
                UIA_IsEnabledPropertyId => (!self.disabled).into(),
                UIA_IsKeyboardFocusablePropertyId => self.focusable.into(),
                UIA_IsControlElementPropertyId | UIA_IsContentElementPropertyId => true.into(),
                UIA_IsPasswordPropertyId => self.secret.into(),
                UIA_IsDialogPropertyId => (self.role == Role::Dialog).into(),
                UIA_HeadingLevelPropertyId if self.level > 0 => {
                    (HeadingLevel_None.0 + i32::from(self.level.min(9))).into()
                }
                UIA_LandmarkTypePropertyId => match self.landmark? {
                    Landmark::Main => UIA_MainLandmarkTypeId.0.into(),
                    Landmark::Navigation => UIA_NavigationLandmarkTypeId.0.into(),
                    Landmark::Search => UIA_SearchLandmarkTypeId.0.into(),
                },
                UIA_PositionInSetPropertyId => (self.place?.0 as i32).into(),
                UIA_SizeOfSetPropertyId => (self.place?.1 as i32).into(),
                _ => return None,
            })
        }
    }

    // Its methods run on threads of UI Automation.
    const _: fn() = || {
        fn check<T: Send + Sync>() {}
        check::<Element>();
    };

    /// One element of a window. Holds no data but its ID, so it is never out of date.
    #[implement(
        ISimple,
        IFragment,
        IRoot,
        IInvokeProvider,
        IToggleProvider,
        ISelectionItem,
        IExpandCollapseProvider,
        IRangeValueProvider,
        IValueProvider,
        IScrollProvider
    )]
    struct Element {
        shared: Arc<Shared>,
        id: u64,
    }

    const WINDOW_ID: u64 = 0;

    /// Hands an element over to COM.
    fn com<I: Interface>(element: Element) -> I
    where
        Element_Impl: ComObjectInterface<I>,
    {
        ComObject::new(element).to_interface()
    }

    impl Element {
        fn read<T>(&self, get: impl FnOnce(&Tree, &Node) -> Result<T>) -> Result<T> {
            let tree = self.shared.tree()?;
            match tree.node(self.id) {
                Some(node) => get(&tree, node),
                // Before the first frame there is at least the window.
                None if self.id == WINDOW_ID => get(&tree, &Node::default()),
                None => Err(NOT_AVAILABLE.into()),
            }
        }

        fn ask(&self, request: impl FnOnce(u64) -> Request) -> Result<()> {
            self.read(|_, node| {
                if node.disabled {
                    return Err(NOT_ENABLED.into());
                }
                self.shared.ask(request(node.id));
                Ok(())
            })
        }

        fn sibling(&self, id: u64) -> Element {
            Element {
                shared: self.shared.clone(),
                id,
            }
        }

        fn state<T>(&self, get: impl FnOnce(&Node) -> Option<T>) -> Result<T> {
            self.read(|_, node| get(node).ok_or_else(|| NOT_AVAILABLE.into()))
        }

        fn property(&self, id: UIA_PROPERTY_ID) -> Result<VARIANT> {
            self.read(|tree, node| {
                Ok(match id {
                    UIA_HasKeyboardFocusPropertyId => {
                        let here = tree.focused().is_some_and(|f| f.id == self.id);
                        (here && self.shared.is_in_front()).into()
                    }
                    UIA_IsOffscreenPropertyId => {
                        let hwnd = HWND(self.shared.hwnd as *mut c_void);
                        // In the tray it is hidden.
                        let shown = unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() };
                        (!shown).into()
                    }
                    // Windows describes the window itself.
                    UIA_AutomationIdPropertyId | UIA_NamePropertyId if self.id == WINDOW_ID => {
                        VARIANT::default()
                    }
                    _ => node.property(id).unwrap_or_default(),
                })
            })
        }

        fn host(&self) -> Result<Option<IRawElementProviderSimple>> {
            if self.id != WINDOW_ID || self.shared.hwnd == 0 {
                return Ok(None);
            }
            let api = api().ok_or(E_FAIL)?;
            let mut host = std::ptr::null_mut();
            unsafe {
                (api.host_provider)(HWND(self.shared.hwnd as *mut c_void), &mut host).ok()?;
                Ok((!host.is_null()).then(|| IRawElementProviderSimple::from_raw(host)))
            }
        }

        fn next(&self, way: NavigateDirection) -> Result<Option<IFragment>> {
            let step = match way {
                NavigateDirection_Parent => Step::Parent,
                NavigateDirection_FirstChild => Step::First,
                NavigateDirection_LastChild => Step::Last,
                NavigateDirection_NextSibling => Step::Next,
                NavigateDirection_PreviousSibling => Step::Previous,
                _ => return Err(E_INVALIDARG.into()),
            };
            self.read(|tree, _| Ok(tree.step(self.id, step).map(|n| com(self.sibling(n.id)))))
        }

        fn place(&self) -> Result<UiaRect> {
            self.read(|tree, node| {
                let (scale, origin) = (f64::from(tree.scale), self.shared.origin());
                Ok(UiaRect {
                    left: f64::from(origin.x) + f64::from(node.rect.x) * scale,
                    top: f64::from(origin.y) + f64::from(node.rect.y) * scale,
                    width: f64::from(node.rect.w) * scale,
                    height: f64::from(node.rect.h) * scale,
                })
            })
        }

        fn at_point(&self, x: f64, y: f64) -> Result<Option<IFragment>> {
            let tree = self.shared.tree()?;
            if tree.nodes().is_empty() {
                return Ok(None);
            }
            let (scale, origin) = (f64::from(tree.scale.max(0.1)), self.shared.origin());
            let dip = |at: f64, from: i32| ((at - f64::from(from)) / scale) as f32;
            let node = tree.at_point(dip(x, origin.x), dip(y, origin.y));
            Ok(node.map(|n| com(self.sibling(n.id))))
        }
    }

    impl ISimple_Impl for Element_Impl {
        unsafe fn ProviderOptions(&self, out: *mut ProviderOptions) -> HRESULT {
            // Calls come on threads of UI Automation, never by way of the window's own.
            put(out, Ok(ProviderOptions_ServerSideProvider))
        }

        unsafe fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID, out: *mut Provider) -> HRESULT {
            let has = self.read(|_, node| Ok(node.has_pattern(pattern)));
            hand_over(out, has.map(|has| has.then(|| self.to_interface::<IUnknown>())))
        }

        unsafe fn GetPropertyValue(&self, id: UIA_PROPERTY_ID, out: *mut VARIANT) -> HRESULT {
            put(out, self.property(id))
        }

        unsafe fn HostRawElementProvider(&self, out: *mut Provider) -> HRESULT {
            hand_over(out, self.host())
        }
    }

    impl IFragment_Impl for Element_Impl {
        unsafe fn Navigate(&self, way: NavigateDirection, out: *mut Provider) -> HRESULT {
            hand_over(out, self.next(way))
        }

        unsafe fn GetRuntimeId(&self, out: *mut *mut SAFEARRAY) -> HRESULT {
            put(out, match self.id {
                // Windows makes one from the window handle.
                WINDOW_ID => Ok(std::ptr::null_mut()),
                id => int_array(&[APPEND_RUNTIME_ID, id as i32, (id >> 32) as i32]),
            })
        }

        unsafe fn BoundingRectangle(&self, out: *mut UiaRect) -> HRESULT {
            put(out, self.place())
        }

        unsafe fn GetEmbeddedFragmentRoots(&self, out: *mut *mut SAFEARRAY) -> HRESULT {
            put(out, Ok(std::ptr::null_mut()))
        }

        unsafe fn SetFocus(&self) -> HRESULT {
            done(self.ask(Request::Focus))
        }

        unsafe fn FragmentRoot(&self, out: *mut Provider) -> HRESULT {
            hand_over(out, Ok(Some(com::<IRoot>(self.sibling(WINDOW_ID)))))
        }
    }

    impl IRoot_Impl for Element_Impl {
        unsafe fn ElementProviderFromPoint(&self, x: f64, y: f64, out: *mut Provider) -> HRESULT {
            hand_over(out, self.at_point(x, y))
        }

        unsafe fn GetFocus(&self, out: *mut Provider) -> HRESULT {
            let focus = self.shared.tree().map(|tree| {
                let node = tree.focused().filter(|n| n.id != WINDOW_ID)?;
                Some(com::<IFragment>(self.sibling(node.id)))
            });
            hand_over(out, focus)
        }
    }

    impl IInvokeProvider_Impl for Element_Impl {
        fn Invoke(&self) -> Result<()> {
            self.ask(Request::Press)
        }
    }

    impl IToggleProvider_Impl for Element_Impl {
        fn Toggle(&self) -> Result<()> {
            self.ask(Request::Press)
        }

        fn ToggleState(&self) -> Result<ToggleState> {
            self.state(|n| n.toggled).map(toggle_state)
        }
    }

    fn toggle_state(on: bool) -> ToggleState {
        if on {
            ToggleState_On
        } else {
            ToggleState_Off
        }
    }

    impl ISelectionItem_Impl for Element_Impl {
        unsafe fn Select(&self) -> HRESULT {
            done(self.ask(Request::Press))
        }

        unsafe fn AddToSelection(&self) -> HRESULT {
            done(self.ask(Request::Press))
        }

        unsafe fn RemoveFromSelection(&self) -> HRESULT {
            E_INVALIDARG
        }

        unsafe fn IsSelected(&self, out: *mut BOOL) -> HRESULT {
            put(out, self.state(|n| n.selected).map(BOOL::from))
        }

        unsafe fn SelectionContainer(&self, out: *mut Provider) -> HRESULT {
            hand_over::<ISimple>(out, Ok(None))
        }
    }

    impl IExpandCollapseProvider_Impl for Element_Impl {
        fn Expand(&self) -> Result<()> {
            match self.state(|n| n.expanded)? {
                true => Ok(()),
                false => self.ask(Request::Press),
            }
        }

        fn Collapse(&self) -> Result<()> {
            match self.state(|n| n.expanded)? {
                true => self.ask(Request::Press),
                false => Ok(()),
            }
        }

        fn ExpandCollapseState(&self) -> Result<ExpandCollapseState> {
            self.state(|n| n.expanded).map(expand_state)
        }
    }

    fn expand_state(open: bool) -> ExpandCollapseState {
        if open {
            ExpandCollapseState_Expanded
        } else {
            ExpandCollapseState_Collapsed
        }
    }

    impl IRangeValueProvider_Impl for Element_Impl {
        fn SetValue(&self, val: f64) -> Result<()> {
            let range = self.state(|n| n.range)?;
            if !(range.min..=range.max).contains(&val) {
                return Err(E_INVALIDARG.into());
            }
            self.ask(|id| Request::SetNumber(id, val))
        }

        fn Value(&self) -> Result<f64> {
            self.state(|n| n.range).map(|r| r.value)
        }

        fn IsReadOnly(&self) -> Result<BOOL> {
            self.state(|n| Some(n.disabled)).map(BOOL::from)
        }

        fn Maximum(&self) -> Result<f64> {
            self.state(|n| n.range).map(|r| r.max)
        }

        fn Minimum(&self) -> Result<f64> {
            self.state(|n| n.range).map(|r| r.min)
        }

        fn LargeChange(&self) -> Result<f64> {
            self.state(|n| n.range).map(|r| r.step * 2.0)
        }

        fn SmallChange(&self) -> Result<f64> {
            self.state(|n| n.range).map(|r| r.step)
        }
    }

    impl IValueProvider_Impl for Element_Impl {
        fn SetValue(&self, val: &PCWSTR) -> Result<()> {
            if !self.state(|n| Some(n.role == Role::Edit))? {
                return Err(E_INVALIDARG.into());
            }
            let text = if val.is_null() {
                String::new()
            } else {
                String::from_utf16_lossy(unsafe { val.as_wide() })
            };
            self.ask(|id| Request::SetText(id, text))
        }

        fn Value(&self) -> Result<BSTR> {
            self.state(|n| n.value.as_deref().map(BSTR::from))
        }

        fn IsReadOnly(&self) -> Result<BOOL> {
            self.state(|n| Some(n.role != Role::Edit)).map(BOOL::from)
        }
    }

    impl IScrollProvider_Impl for Element_Impl {
        fn Scroll(&self, _across: ScrollAmount, down: ScrollAmount) -> Result<()> {
            let by = match down {
                ScrollAmount_LargeIncrement => 0.88,
                ScrollAmount_LargeDecrement => -0.88,
                ScrollAmount_SmallIncrement => 0.15,
                ScrollAmount_SmallDecrement => -0.15,
                _ => return Ok(()),
            };
            self.ask(|id| Request::ScrollBy(id, by))
        }

        fn SetScrollPercent(&self, _across: f64, down: f64) -> Result<()> {
            match down {
                d if d < 0.0 => Ok(()),
                d if d <= 100.0 => self.ask(|id| Request::ScrollTo(id, d)),
                _ => Err(E_INVALIDARG.into()),
            }
        }

        fn HorizontalScrollPercent(&self) -> Result<f64> {
            Ok(UIA_ScrollPatternNoScroll)
        }

        fn VerticalScrollPercent(&self) -> Result<f64> {
            self.state(|n| n.scroll).map(|s| s.at)
        }

        fn HorizontalViewSize(&self) -> Result<f64> {
            Ok(100.0)
        }

        fn VerticalViewSize(&self) -> Result<f64> {
            self.state(|n| n.scroll).map(|s| s.view)
        }

        fn HorizontallyScrollable(&self) -> Result<BOOL> {
            Ok(false.into())
        }

        fn VerticallyScrollable(&self) -> Result<BOOL> {
            Ok(true.into())
        }
    }

    #[derive(Debug)]
    enum Event {
        Focus(u64),
        Structure,
        Changed(u64, UIA_PROPERTY_ID, VARIANT, VARIANT),
        Say(String, Voice, &'static str),
    }

    /// The window's own side, on its thread.
    struct Host {
        shared: Arc<Shared>,
        /// What UI Automation was given for the window itself.
        root: ISimple,
        events: Vec<Event>,
        focus: u64,
        structure_at: u64,
        structure_due: bool,
        value_at: u64,
    }

    thread_local! {
        static HOSTS: RefCell<Vec<Host>> = const { RefCell::new(Vec::new()) };
    }

    fn with_host<T>(hwnd: isize, run: impl FnOnce(&mut Host) -> T) -> Option<T> {
        if !IN_USE.load(Ordering::Relaxed) {
            return None;
        }
        HOSTS.with(|hosts| {
            let mut hosts = hosts.try_borrow_mut().ok()?;
            hosts.iter_mut().find(|h| h.shared.hwnd == hwnd).map(run)
        })
    }

    fn element(shared: &Arc<Shared>, id: u64) -> ISimple {
        com(Element { shared: shared.clone(), id })
    }

    /// Answers `WM_GETOBJECT`. `None` leaves the message to Windows.
    pub fn on_get_object(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        if lparam.0 as i32 != ROOT_OBJECT {
            return None;
        }
        let api = api()?;
        IN_USE.store(true, Ordering::Relaxed);
        let key = hwnd.0 as isize;
        let root = with_host(key, |host| host.root.clone()).or_else(|| {
            let shared = Arc::new(Shared::new(key));
            let root = element(&shared, WINDOW_ID);
            HOSTS.with(|hosts| {
                hosts.try_borrow_mut().ok()?.push(Host {
                    shared: shared.clone(),
                    root: root.clone(),
                    events: Vec::new(),
                    focus: WINDOW_ID,
                    structure_at: 0,
                    structure_due: false,
                    value_at: 0,
                });
                Some(())
            })?;
            // Nothing was recorded for a screen reader so far: draw a frame.
            shared.wake_window();
            Some(root)
        })?;
        Some(unsafe { (api.return_provider)(hwnd, wparam, lparam, root.as_raw()) })
    }

    /// Whether somebody reads this window, so that it should publish its frames.
    pub fn is_watched(hwnd: isize) -> bool {
        with_host(hwnd, |host| {
            let last = host.shared.last_call.load(Ordering::Relaxed);
            let last = last.max(LAST_KEY.load(Ordering::Relaxed));
            now_ms().saturating_sub(last) <= FORGET_MS
        })
        .is_some_and(|recent| recent && is_connected())
    }

    /// Whether there is anybody to announce something to, even if they were quiet for a while.
    pub fn is_open(hwnd: isize) -> bool {
        with_host(hwnd, |_| ()).is_some() && is_connected()
    }

    /// Has the window draw once more, as the tree is out of date.
    pub fn want_frame(hwnd: isize) {
        with_host(hwnd, |host| {
            host.shared.wants_frame.store(true, Ordering::Relaxed);
            host.shared.wake_window();
        });
    }

    fn is_connected() -> bool {
        api().is_some_and(|api| unsafe { (api.clients_listening)() }.as_bool())
    }

    /// Somebody who navigates with the keyboard wants to hear where they are.
    pub fn note_key() {
        if IN_USE.load(Ordering::Relaxed) {
            LAST_KEY.store(now_ms(), Ordering::Relaxed);
        }
    }

    /// The window has come to the front: says where the keyboard is, as that was kept quiet while
    /// another program had it.
    pub fn note_front(hwnd: isize) {
        with_host(hwnd, |host| {
            if host.focus != WINDOW_ID {
                host.events.push(Event::Focus(host.focus));
                host.shared.wake_window();
            }
        });
    }

    /// Replaces the tree of a window, which then gets a message to `flush` the changes.
    pub fn publish(hwnd: isize, tree: Tree) {
        with_host(hwnd, |host| {
            let tree = Arc::new(tree);
            let before = {
                let mut shown = host.shared.lock();
                let before = std::mem::replace(&mut shown.tree, tree.clone());
                shown.ready = true;
                before
            };
            host.shared.first.notify_all();
            host.note_changes(&before, &tree);
            if host.structure_due && hwnd != 0 {
                // Another frame may be a long time in coming.
                let window = HWND(hwnd as *mut c_void);
                let ms = STRUCTURE_EVERY_MS as u32;
                unsafe { SetTimer(Some(window), STRUCTURE_TIMER, ms, Some(on_structure_timer)) };
            }
            if !host.events.is_empty() {
                // `flush` has to wait until nothing of the window is borrowed.
                host.shared.wake_window();
            }
        });
    }

    unsafe extern "system" fn on_structure_timer(hwnd: HWND, _: u32, id: usize, _: u32) {
        let _ = KillTimer(Some(hwnd), id);
        with_host(hwnd.0 as isize, |host| {
            if std::mem::take(&mut host.structure_due) {
                host.structure_at = now_ms();
                host.events.push(Event::Structure);
                host.shared.wake_window();
            }
        });
    }

    impl Host {
        fn note_changes(&mut self, before: &Tree, tree: &Tree) {
            if before.same(tree) && !self.structure_due {
                return;
            }
            let now = now_ms();
            self.structure_due |= !before.same_elements(tree);
            if self.structure_due && now.saturating_sub(self.structure_at) >= STRUCTURE_EVERY_MS {
                self.structure_due = false;
                self.structure_at = now;
                self.events.push(Event::Structure);
            }
            let focus = tree.focused().map_or(WINDOW_ID, |n| n.id);
            if std::mem::replace(&mut self.focus, focus) != focus {
                self.events.push(Event::Focus(focus));
            }
            for node in tree.nodes().iter().skip(1) {
                let Some(old) = before.node(node.id).filter(|old| *old != node) else {
                    continue;
                };
                let mut push = |id, a: VARIANT, b: VARIANT| {
                    self.events.push(Event::Changed(node.id, id, a, b));
                };
                // The name of a text is what it says; the only one that changes is a running clock.
                if old.name != node.name && node.role != Role::Text {
                    let (a, b) = (old.name.as_str(), node.name.as_str());
                    push(UIA_NamePropertyId, a.into(), b.into());
                }
                if let (Some(a), Some(b)) = (old.toggled, node.toggled) {
                    if a != b {
                        let (a, b) = (toggle_state(a).0, toggle_state(b).0);
                        push(UIA_ToggleToggleStatePropertyId, a.into(), b.into());
                    }
                }
                if let (Some(a), Some(b)) = (old.expanded, node.expanded) {
                    if a != b {
                        let (a, b) = (expand_state(a).0, expand_state(b).0);
                        push(UIA_ExpandCollapseExpandCollapseStatePropertyId, a.into(), b.into());
                    }
                }
                if let (Some(a), Some(true)) = (old.selected, node.selected) {
                    if !a {
                        push(UIA_SelectionItemIsSelectedPropertyId, a.into(), true.into());
                    }
                }
                if node.id != focus {
                    continue;
                }
                if let (Role::Edit, Some(a), Some(b)) = (node.role, &old.value, &node.value) {
                    if a != b {
                        push(UIA_ValueValuePropertyId, a.as_str().into(), b.as_str().into());
                    }
                }
                if let (Some(a), Some(b)) = (old.range, node.range) {
                    // Playback moves the progress slider all the time; only a jump is news.
                    let news = (b.value - a.value).abs() >= b.step.max(1e-6) * 0.45;
                    if news && now.saturating_sub(self.value_at) >= VALUE_EVERY_MS {
                        self.value_at = now;
                        push(UIA_RangeValueValuePropertyId, a.value.into(), b.value.into());
                        if let (Some(a), Some(b)) = (&old.value, &node.value) {
                            push(UIA_ValueValuePropertyId, a.as_str().into(), b.as_str().into());
                        }
                    }
                }
            }
        }
    }

    /// Reads `text` out. `topic` names what it is about; a newer one takes its place.
    pub fn announce(hwnd: isize, text: &str, voice: Voice, topic: &'static str) {
        if text.trim().is_empty() {
            return;
        }
        with_host(hwnd, |host| {
            host.events.retain(|e| !matches!(e, Event::Say(_, _, t) if *t == topic));
            host.events.push(Event::Say(text.to_string(), voice, topic));
            host.shared.wake_window();
        });
    }

    /// Tells the clients what has changed. Call it while nothing of the window is borrowed, as
    /// they may ask back at once.
    pub fn flush(hwnd: isize) {
        let taken = with_host(hwnd, |host| {
            (!host.events.is_empty())
                .then(|| (std::mem::take(&mut host.events), host.shared.clone()))
        });
        let (Some(Some((events, shared))), Some(api)) = (taken, api()) else {
            return;
        };
        if !is_connected() {
            return;
        }
        for event in events {
            raise(api, &shared, event);
        }
    }

    fn raise(api: &Api, shared: &Arc<Shared>, event: Event) {
        let window = || element(shared, WINDOW_ID);
        // A client that has gone away is no trouble of ours.
        let _ = unsafe {
            match event {
                // A reader would leave the program in front and come here.
                Event::Focus(_) if !shared.is_in_front() => return,
                Event::Focus(id) => {
                    let to = element(shared, id);
                    (api.raise_event)(to.as_raw(), UIA_AutomationFocusChangedEventId)
                }
                Event::Structure => {
                    let mut id = [0i32];
                    (api.raise_structure)(
                        window().as_raw(),
                        StructureChangeType_ChildrenInvalidated,
                        id.as_mut_ptr(),
                        1,
                    )
                }
                Event::Changed(id, property, old, new) => {
                    let of = element(shared, id);
                    // The callee only reads them, so they stay ours to free.
                    let (mut old, mut new) = (ManuallyDrop::new(old), ManuallyDrop::new(new));
                    let done = (api.raise_property)(
                        of.as_raw(),
                        property,
                        std::ptr::read(&old),
                        std::ptr::read(&new),
                    );
                    ManuallyDrop::drop(&mut old);
                    ManuallyDrop::drop(&mut new);
                    done
                }
                Event::Say(text, voice, topic) => {
                    let Some(say) = api.raise_notification else {
                        return;
                    };
                    let (kind, processing) = match voice {
                        Voice::Polite => {
                            (NotificationKind_Other, NotificationProcessing_CurrentThenMostRecent)
                        }
                        Voice::Urgent => {
                            (NotificationKind_ActionAborted, NotificationProcessing_ImportantAll)
                        }
                    };
                    let (text, topic) = (BSTR::from(text.as_str()), BSTR::from(topic));
                    say(
                        window().as_raw(),
                        kind,
                        processing,
                        ManuallyDrop::new(std::ptr::read(&text)),
                        ManuallyDrop::new(std::ptr::read(&topic)),
                    )
                }
            }
        };
    }

    /// Whether the window should draw a frame for somebody who has just come.
    pub fn take_wants_frame(hwnd: isize) -> bool {
        with_host(hwnd, |host| host.shared.wants_frame.swap(false, Ordering::Relaxed))
            .unwrap_or(false)
    }

    /// What the clients have asked for since the last call.
    pub fn take_requests(hwnd: isize) -> Vec<Request> {
        with_host(hwnd, |host| {
            let mut waiting = host.shared.requests.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *waiting)
        })
        .unwrap_or_default()
    }

    #[cfg(test)]
    pub(super) fn shared_for_test(tree: Tree) -> Arc<Shared> {
        let shared = Arc::new(Shared::new(0));
        *shared.lock() = Shown { tree: Arc::new(tree), ready: true, gone: false };
        shared
    }

    #[cfg(test)]
    pub(super) fn element_for_test(shared: &Arc<Shared>, id: u64) -> IRawElementProviderFragmentRoot {
        com::<IRoot>(Element { shared: shared.clone(), id }).cast().expect("the same ID")
    }

    #[cfg(test)]
    pub(super) fn requests_for_test(shared: &Shared) -> Vec<Request> {
        std::mem::take(&mut *shared.requests.lock().expect("requests"))
    }

    #[cfg(test)]
    pub(super) fn close_for_test(shared: &Shared) {
        shared.lock().gone = true;
    }

    /// Lets go of a window that is being destroyed.
    pub fn on_destroy(hwnd: HWND) {
        let key = hwnd.0 as isize;
        let host = HOSTS.with(|hosts| {
            let mut hosts = hosts.try_borrow_mut().ok()?;
            let at = hosts.iter().position(|h| h.shared.hwnd == key)?;
            Some(hosts.swap_remove(at))
        });
        let Some(Host { shared, root, .. }) = host else {
            return;
        };
        {
            let mut shown = shared.lock();
            shown.gone = true;
            shown.tree = Arc::default();
        }
        shared.first.notify_all();
        let Some(api) = api() else {
            return;
        };
        unsafe {
            let _ = (api.return_provider)(hwnd, WPARAM(0), LPARAM(0), std::ptr::null_mut());
            if let Some(disconnect) = api.disconnect {
                let _ = disconnect(root.as_raw());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: u64, role: Role, name: &str, rect: (f32, f32, f32, f32)) -> Node {
        Node {
            id,
            role,
            name: name.into(),
            rect: Bounds { x: rect.0, y: rect.1, w: rect.2, h: rect.3 },
            ..Node::default()
        }
    }

    /// A window with a sidebar of two rows and a player bar.
    fn sample() -> Tree {
        let mut t = Tree::new(node(0, Role::Window, "App", (0.0, 0.0, 400.0, 300.0)), 1.5);
        let side = t.add(0, node(10, Role::Group, "Sidebar", (0.0, 0.0, 100.0, 300.0)));
        let home = Node { selected: Some(true), press: true, ..node(11, Role::ListItem, "Home", (0.0, 20.0, 100.0, 30.0)) };
        let home = t.add(side, home);
        t.set_focus(home);
        t.add(side, node(12, Role::ListItem, "Search", (0.0, 50.0, 100.0, 30.0)));
        let bar = t.add(0, node(20, Role::ToolBar, "Player", (120.0, 240.0, 260.0, 50.0)));
        let volume = Node {
            range: Some(Range { value: 40.0, min: 0.0, max: 100.0, step: 5.0 }),
            ..node(21, Role::Slider, "Volume", (300.0, 250.0, 60.0, 30.0))
        };
        t.add(bar, volume);
        t
    }

    #[test]
    fn the_tree_is_walked_in_all_directions() {
        let t = sample();
        let go = |id, step| t.step(id, step).map(|n| n.id);
        assert_eq!(go(0, Step::First), Some(10));
        assert_eq!(go(0, Step::Last), Some(20));
        assert_eq!((go(0, Step::Parent), go(0, Step::Next)), (None, None));
        assert_eq!((go(10, Step::Next), go(20, Step::Next)), (Some(20), None));
        assert_eq!((go(12, Step::Previous), go(11, Step::Previous)), (Some(11), None));
        assert_eq!(go(12, Step::Parent), Some(10));
        assert_eq!(go(99, Step::Parent), None);
        assert_eq!(t.at_point(50.0, 60.0).map(|n| n.id), Some(12));
        assert_eq!(t.at_point(110.0, 60.0).map(|n| n.id), Some(0));
    }

    #[test]
    fn the_same_button_twice_gets_two_ids() {
        let mut t = Tree::new(Node::default(), 1.0);
        let (a, b) = (Node { id: 7, ..Node::default() }, Node { id: 7, ..Node::default() });
        let (a, b) = (t.add(0, a), t.add(0, b));
        assert_eq!(t.nodes()[a].id, 7);
        assert_ne!(t.nodes()[b].id, 7);
        assert_eq!(t.step(7, Step::Next).map(|n| n.id), Some(t.nodes()[b].id));
    }

    #[test]
    fn the_provider_answers_from_the_published_tree() {
        use windows::core::Interface;
        use windows::Win32::UI::Accessibility::*;
        let shared = provider::shared_for_test(sample());
        let root: IRawElementProviderFragmentRoot = provider::element_for_test(&shared, 0);
        unsafe {
            let window: IRawElementProviderFragment = root.cast().expect("fragment");
            let side = window.Navigate(NavigateDirection_FirstChild).expect("sidebar");
            let home = side.Navigate(NavigateDirection_FirstChild).expect("home");
            assert!(home.Navigate(NavigateDirection_PreviousSibling).is_err());
            let r = home.BoundingRectangle().expect("rect");
            assert_eq!((r.top, r.height, r.width), (30.0, 45.0, 150.0), "in pixels");
            let simple: IRawElementProviderSimple = home.cast().expect("simple");
            let name = simple.GetPropertyValue(UIA_NamePropertyId).expect("name");
            assert_eq!(name.to_string(), "Home");
            assert!(simple.GetPatternProvider(UIA_TogglePatternId).is_err());
            let item: ISelectionItemProvider =
                simple.GetPatternProvider(UIA_SelectionItemPatternId).expect("item").cast().expect("item");
            assert!(item.IsSelected().expect("selected").as_bool());
            item.Select().expect("press");

            let bar = window.Navigate(NavigateDirection_LastChild).expect("player");
            let volume = bar.Navigate(NavigateDirection_FirstChild).expect("volume");
            let slider: IRangeValueProvider = volume.cast().expect("slider");
            assert_eq!((slider.Value().expect("value"), slider.Maximum().expect("max")), (40.0, 100.0));
            assert!(slider.SetValue(140.0).is_err(), "out of range");
            slider.SetValue(60.0).expect("set");
            assert_eq!(
                provider::requests_for_test(&shared),
                [Request::Press(11), Request::SetNumber(21, 60.0)]
            );

            provider::close_for_test(&shared);
            assert!(home.BoundingRectangle().is_err(), "the window is gone");
        }
    }

    #[test]
    fn where_there_is_nothing_the_out_parameter_is_empty() {
        use windows::core::{Interface, HRESULT};
        use windows::Win32::Foundation::{E_POINTER, S_OK};
        use windows::Win32::UI::Accessibility::*;
        let shared = provider::shared_for_test(sample());
        let root = provider::element_for_test(&shared, 0);
        let junk = 0x1234 as *mut std::ffi::c_void;
        let check = |call: &dyn Fn(*mut *mut std::ffi::c_void) -> HRESULT| {
            let mut out = junk;
            assert_eq!((call(&mut out), out.is_null()), (S_OK, true));
            assert_eq!(call(std::ptr::null_mut()), E_POINTER);
        };
        unsafe {
            let simple: IRawElementProviderSimple = root.cast().expect("simple");
            let part: IRawElementProviderFragment = root.cast().expect("fragment");
            let item: ISelectionItemProvider = root.cast().expect("item");
            let table = simple.vtable();
            check(&|out| (table.GetPatternProvider)(simple.as_raw(), UIA_TogglePatternId, out));
            check(&|out| (table.HostRawElementProvider)(simple.as_raw(), out));
            check(&|out| (part.vtable().Navigate)(part.as_raw(), NavigateDirection_Parent, out));
            let (x, y) = (f64::MAX, f64::MAX);
            let mut hit = junk;
            // Beside everything there is still the window.
            assert_eq!((root.vtable().ElementProviderFromPoint)(root.as_raw(), x, y, &mut hit), S_OK);
            assert!(hit != junk && !hit.is_null());
            drop(IRawElementProviderFragment::from_raw(hit));
            check(&|out| (item.vtable().SelectionContainer)(item.as_raw(), out));
            // A failure leaves nothing behind either.
            let mut out = junk;
            let way = NavigateDirection(99);
            assert!((part.vtable().Navigate)(part.as_raw(), way, &mut out).is_err());
            assert!(out.is_null());
        }
    }

    /// The whole way: a client of Windows, the message of the window, calls on other threads and
    /// the end of the window while the client still holds an element.
    #[test]
    fn a_client_reads_and_presses_a_real_window() {
        use std::sync::{mpsc, Mutex};
        use std::time::{Duration, Instant};
        use windows::core::w;
        use windows::Win32::Foundation::{E_NOTIMPL, HWND, LPARAM, LRESULT, WPARAM};
        use windows::Win32::System::Com::{
            CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
        };
        use windows::Win32::UI::Accessibility::*;
        use windows::Win32::UI::WindowsAndMessaging::*;

        static ASKED: Mutex<Vec<Request>> = Mutex::new(Vec::new());
        unsafe extern "system" fn window(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            let key = hwnd.0 as isize;
            match msg {
                WM_GETOBJECT => {
                    if let Some(answer) = on_get_object(hwnd, wp, lp) {
                        return answer;
                    }
                }
                WM_APP_ACCESSIBILITY => {
                    ASKED.lock().expect("asked").extend(take_requests(key));
                    if take_wants_frame(key) {
                        publish(key, sample());
                    }
                    flush(key);
                    return LRESULT(0);
                }
                WM_DESTROY => {
                    on_destroy(hwnd);
                    PostQuitMessage(0);
                    return LRESULT(0);
                }
                _ => {}
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }

        let (tell, told) = mpsc::channel();
        let ui = std::thread::spawn(move || unsafe {
            let class = WNDCLASSW {
                lpfnWndProc: Some(window),
                lpszClassName: w!("AMLightAccessibilityTest"),
                ..Default::default()
            };
            RegisterClassW(&class);
            let (style, name) = (WS_POPUP | WS_VISIBLE, w!("Test"));
            let hwnd = CreateWindowExW(
                WS_EX_NOACTIVATE, class.lpszClassName, name, style, 0, 0, 600, 450, None, None, None, None,
            );
            tell.send(hwnd.map(|h| h.0 as isize)).expect("told");
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                DispatchMessageW(&msg);
            }
        });
        let hwnd = HWND(told.recv().expect("window").expect("window") as *mut _);
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let client: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).expect("client");
            let root = client.ElementFromHandle(hwnd).expect("window");
            // By steps, as a search is not to be had in Wine.
            let all = client.CreateTrueCondition().expect("condition");
            let walker = client.CreateTreeWalker(&all).expect("walker");
            let child = |of: &IUIAutomationElement, name: &str| {
                let start = Instant::now();
                while start.elapsed() < Duration::from_secs(5) {
                    let mut at = walker.GetFirstChildElement(of);
                    while let Ok(e) = at {
                        if e.CurrentName().is_ok_and(|n| n == *name) {
                            return e;
                        }
                        at = walker.GetNextSiblingElement(&e);
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                panic!("no {name}");
            };
            let home = child(&child(&root, "Sidebar"), "Home");
            let volume = child(&child(&root, "Player"), "Volume");
            assert_eq!(home.CurrentControlType().expect("type"), UIA_ListItemControlTypeId);
            let r = home.CurrentBoundingRectangle().expect("place");
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            assert!(h > 0 && w >= h * 3, "100 by 30: {r:?}");
            // Wine does not tell.
            if let Ok(here) = home.CurrentHasKeyboardFocus() {
                assert_eq!(here.as_bool(), GetForegroundWindow() == hwnd, "only the window in front");
            }
            let above = walker.GetParentElement(&home).expect("parent");
            assert_eq!(above.CurrentName().expect("name").to_string(), "Sidebar");
            let item = home.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId);
            // Wine cannot press anything.
            if item.as_ref().err().is_none_or(|e| e.code() != E_NOTIMPL) {
                item.expect("item").Select().expect("press");
                let volume: IUIAutomationRangeValuePattern =
                    volume.GetCurrentPatternAs(UIA_RangeValuePatternId).expect("slider");
                assert_eq!(volume.CurrentValue().expect("value"), 40.0);
                volume.SetValue(60.0).expect("set");
                let want = [Request::Press(11), Request::SetNumber(21, 60.0)];
                let start = Instant::now();
                while *ASKED.lock().expect("asked") != want && start.elapsed() < Duration::from_secs(5) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                assert_eq!(*ASKED.lock().expect("asked"), want);
            }

            PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)).expect("close");
            ui.join().expect("the window closes");
            assert!(home.CurrentName().map_or(true, |n| n.is_empty()), "the window is gone");
        }
    }
}
