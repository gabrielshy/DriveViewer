//! An `IDropSource`: Escape cancels, releasing the left button drops, default cursors.

use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::Foundation::{
    DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, S_OK,
};
use windows::Win32::System::Ole::{DROPEFFECT, IDropSource, IDropSource_Impl};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
use windows_core::{BOOL, HRESULT, implement};

use crate::trace;

#[implement(IDropSource)]
#[derive(Default)]
pub(crate) struct DropSource {
    queries: AtomicU32,
    feedbacks: AtomicU32,
}

impl IDropSource_Impl for DropSource_Impl {
    fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        let n = self.queries.fetch_add(1, Ordering::Relaxed);
        let result = if escape.as_bool() {
            DRAGDROP_S_CANCEL
        } else if keys.0 & MK_LBUTTON.0 == 0 {
            DRAGDROP_S_DROP
        } else {
            S_OK
        };
        if n == 0 || result != S_OK {
            trace(&format!(
                "QueryContinueDrag #{n} keys {:#x} -> {result:?}",
                keys.0
            ));
        }
        result
    }

    fn GiveFeedback(&self, effect: DROPEFFECT) -> HRESULT {
        let n = self.feedbacks.fetch_add(1, Ordering::Relaxed);
        if n == 0 {
            trace(&format!("GiveFeedback #0 effect {}", effect.0));
        }
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}
