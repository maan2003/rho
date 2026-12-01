//! Typing composed text into Chrome (`zwp_text_input_v3`). The window's
//! input method composes; what it composes is told to the text field Chrome
//! enabled, as the text-input protocol's preedit and commit, in order with
//! the keys. Smithay's own text input serves an input method in this
//! compositor, which it has none of, so the protocol is served here.

use smithay::reexports::wayland_protocols::wp::text_input::zv3::server::zwp_text_input_manager_v3::{
    self, ZwpTextInputManagerV3,
};
use smithay::reexports::wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::{
    self, ZwpTextInputV3,
};
use smithay::reexports::wayland_server::GlobalDispatch;
use smithay::reexports::wayland_server::New;

use super::*;

/// One of Chrome's text inputs.
struct TextInput {
    object: ZwpTextInputV3,
    /// The surface it was told it entered, while it has the keyboard.
    entered: Option<WlSurface>,
    /// Enabled as of its last commit: a text field has the focus.
    enabled: bool,
    /// What its next commit makes of `enabled`.
    pending: Option<bool>,
    /// Its commits so far, the serial `done` answers with.
    commits: u32,
}

/// Every text input Chrome made.
#[derive(Default)]
pub(crate) struct TextInputs(Vec<TextInput>);

/// What the window's input method says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Composed {
    /// Text being composed, with the cursor over it as byte offsets (none
    /// hides it); empty, the composition is gone.
    Preedit {
        text: String,
        cursor: Option<(usize, usize)>,
    },
    /// Text composed and done.
    Commit(String),
}

impl TextInputs {
    /// The keyboard went to `surface`: the text inputs of its client
    /// enter it, the rest leave what they had.
    pub(crate) fn focus(&mut self, surface: Option<&WlSurface>) {
        for input in &mut self.0 {
            if let Some(left) = input.entered.take()
                && left.is_alive()
            {
                input.object.leave(&left);
            }
            input.enabled = false;
            if let Some(surface) = surface
                && surface.id().same_client_as(&input.object.id())
            {
                input.object.enter(surface);
                input.entered = Some(surface.clone());
            }
        }
    }

    /// Tells the enabled text input what was composed. Answers whether
    /// one was there to hear it.
    pub(crate) fn compose(&self, composed: &Composed) -> bool {
        let mut heard = false;
        for input in self
            .0
            .iter()
            .filter(|input| input.enabled && input.entered.is_some())
        {
            match composed {
                Composed::Preedit { text, .. } if text.is_empty() => {
                    input.object.preedit_string(None, 0, 0)
                }
                Composed::Preedit { text, cursor } => {
                    let (begin, end) =
                        cursor.map_or((-1, -1), |(begin, end)| (begin as i32, end as i32));
                    input.object.preedit_string(Some(text.clone()), begin, end);
                }
                Composed::Commit(text) => input.object.commit_string(Some(text.clone())),
            }
            input.object.done(input.commits);
            heard = true;
        }
        heard
    }

    fn get_mut(&mut self, object: &ZwpTextInputV3) -> Option<&mut TextInput> {
        self.0.iter_mut().find(|input| input.object == *object)
    }
}

impl<K: BrowserPageKey> GlobalDispatch<ZwpTextInputManagerV3, ()> for State<K> {
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        manager: New<ZwpTextInputManagerV3>,
        _data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(manager, ());
    }
}

impl<K: BrowserPageKey> Dispatch<ZwpTextInputManagerV3, ()> for State<K> {
    fn request(
        state: &mut Self,
        _client: &Client,
        _manager: &ZwpTextInputManagerV3,
        request: zwp_text_input_manager_v3::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let zwp_text_input_manager_v3::Request::GetTextInput { id, .. } = request else {
            return;
        };
        let object = data_init.init(id, ());
        let mut input = TextInput {
            object,
            entered: None,
            enabled: false,
            pending: None,
            commits: 0,
        };
        if let Some(surface) = state.keyboard.current_focus()
            && surface.id().same_client_as(&input.object.id())
        {
            input.object.enter(&surface);
            input.entered = Some(surface);
        }
        state.text_inputs.0.push(input);
    }
}

impl<K: BrowserPageKey> Dispatch<ZwpTextInputV3, ()> for State<K> {
    fn request(
        state: &mut Self,
        _client: &Client,
        object: &ZwpTextInputV3,
        request: zwp_text_input_v3::Request,
        _data: &(),
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        let Some(input) = state.text_inputs.get_mut(object) else {
            return;
        };
        match request {
            zwp_text_input_v3::Request::Enable => input.pending = Some(true),
            zwp_text_input_v3::Request::Disable => input.pending = Some(false),
            zwp_text_input_v3::Request::Commit => {
                input.commits = input.commits.wrapping_add(1);
                if let Some(enabled) = input.pending.take() {
                    input.enabled = enabled;
                }
            }
            // Where the text field is and what it holds would steer an
            // input method of this compositor's; the window's composes.
            _ => {}
        }
    }

    fn destroyed(state: &mut Self, _client: ClientId, object: &ZwpTextInputV3, _data: &()) {
        state.text_inputs.0.retain(|input| input.object != *object);
    }
}
