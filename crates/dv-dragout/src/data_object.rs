//! An `IDataObject` that offers one format: `CF_HDROP` in an `HGLOBAL`.

use std::mem::ManuallyDrop;

use windows::Win32::Foundation::GlobalFree;
use windows::Win32::Foundation::{
    DV_E_FORMATETC, DV_E_TYMED, E_NOTIMPL, HGLOBAL, OLE_E_ADVISENOTSUPPORTED, S_OK,
};
use windows::Win32::System::Com::{
    DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink, IDataObject, IDataObject_Impl,
    IEnumFORMATETC, IEnumSTATDATA, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::CF_HDROP;
use windows::Win32::UI::Shell::SHCreateStdEnumFmtEtc;
use windows_core::{BOOL, HRESULT, Ref, implement};

use crate::trace;

#[implement(IDataObject)]
pub(crate) struct DataObject {
    hdrop: Vec<u8>,
}

impl DataObject {
    pub(crate) fn new(hdrop: Vec<u8>) -> Self {
        Self { hdrop }
    }
}

fn hdrop_format() -> FORMATETC {
    FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

/// `S_OK` when `format` asks for `CF_HDROP` content in an `HGLOBAL`.
fn matches(format: *const FORMATETC) -> HRESULT {
    // SAFETY: COM callers pass a valid FORMATETC or null, checked here.
    let Some(f) = (unsafe { format.as_ref() }) else {
        return DV_E_FORMATETC;
    };
    if f.cfFormat != CF_HDROP.0 || f.dwAspect != DVASPECT_CONTENT.0 {
        DV_E_FORMATETC
    } else if f.tymed & TYMED_HGLOBAL.0 as u32 == 0 {
        DV_E_TYMED
    } else {
        S_OK
    }
}

impl IDataObject_Impl for DataObject_Impl {
    fn GetData(&self, format: *const FORMATETC) -> windows_core::Result<STGMEDIUM> {
        matches(format).ok()?;
        trace("GetData CF_HDROP");
        // A fresh copy on every call: the caller owns it and frees it with ReleaseStgMedium.
        // SAFETY: a plain moveable allocation of the block's size.
        let global: HGLOBAL = unsafe { GlobalAlloc(GMEM_MOVEABLE, self.hdrop.len())? };
        // SAFETY: `global` was just allocated with at least `hdrop.len()` bytes and nobody
        // else holds it; on a failed lock it is freed here, since no caller will own it.
        unsafe {
            let at = GlobalLock(global) as *mut u8;
            if at.is_null() {
                let err = windows_core::Error::from_thread();
                let _ = GlobalFree(Some(global));
                return Err(err);
            }
            std::ptr::copy_nonoverlapping(self.hdrop.as_ptr(), at, self.hdrop.len());
            let _ = GlobalUnlock(global);
        }
        Ok(STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 { hGlobal: global },
            pUnkForRelease: ManuallyDrop::new(None),
        })
    }

    fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> windows_core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn QueryGetData(&self, format: *const FORMATETC) -> HRESULT {
        matches(format)
    }

    fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, out: *mut FORMATETC) -> HRESULT {
        // SAFETY: COM callers pass a valid out pointer or null, checked here.
        if let Some(out) = unsafe { out.as_mut() } {
            out.ptd = std::ptr::null_mut();
        }
        E_NOTIMPL
    }

    fn SetData(
        &self,
        _: *const FORMATETC,
        _: *const STGMEDIUM,
        _: BOOL,
    ) -> windows_core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumFormatEtc(&self, direction: u32) -> windows_core::Result<IEnumFORMATETC> {
        if direction != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        // SAFETY: the slice outlives the call; the enumerator copies it.
        unsafe { SHCreateStdEnumFmtEtc(&[hdrop_format()]) }
    }

    fn DAdvise(
        &self,
        _: *const FORMATETC,
        _: u32,
        _: Ref<IAdviseSink>,
    ) -> windows_core::Result<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn DUnadvise(&self, _: u32) -> windows_core::Result<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn EnumDAdvise(&self) -> windows_core::Result<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}
