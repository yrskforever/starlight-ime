//! Starlight IME 极薄 TSF COM DLL 导出入口
//!
//! 稳定性铁律：
//! - 所有 extern "system" COM 出口均由 catch_unwind 兜底，永不跨 FFI panic 拖垮宿主进程；
//! - DllCanUnloadNow 恒返回 S_FALSE，防止卸载竞态；
//! - DllMain 仅保存 HMODULE，不做任何锁/线程/COM 操作。

mod diag;
mod edit;
mod ipc;
mod reg;
mod tip;

use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::core::{implement, IUnknown, Interface, Result, GUID, HRESULT};
use windows::Win32::Foundation::{
    BOOL, CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, E_POINTER, HMODULE, S_FALSE,
    S_OK,
};
use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl};
use windows::Win32::System::SystemServices::DLL_PROCESS_ATTACH;

use crate::reg::{register_server, unregister_server, CLSID_STARLIGHT};
use crate::tip::StarlightTip;

static DLL_HMODULE: AtomicIsize = AtomicIsize::new(0);

#[implement(IClassFactory)]
struct StarlightClassFactory;

impl IClassFactory_Impl for StarlightClassFactory_Impl {
    fn CreateInstance(
        &self,
        punkouter: Option<&IUnknown>,
        riid: *const GUID,
        ppvobject: *mut *mut c_void,
    ) -> Result<()> {
        catch_unwind(AssertUnwindSafe(|| unsafe {
            if ppvobject.is_null() {
                return Err(E_POINTER.into());
            }
            *ppvobject = std::ptr::null_mut();
            if punkouter.is_some() {
                return Err(CLASS_E_NOAGGREGATION.into());
            }
            if riid.is_null() {
                return Err(E_POINTER.into());
            }
            let tip: IUnknown = StarlightTip::new(DLL_HMODULE.load(Ordering::Acquire)).into();
            let hr = tip.query(riid, ppvobject);
            if hr.is_ok() {
                Ok(())
            } else {
                Err(hr.into())
            }
        }))
        .unwrap_or_else(|_| Err(E_FAIL.into()))
    }

    fn LockServer(&self, _flock: BOOL) -> Result<()> {
        Ok(())
    }
}

#[no_mangle]
pub unsafe extern "system" fn DllMain(
    hinst_dll: HMODULE,
    fdw_reason: u32,
    _lpv_reserved: *mut c_void,
) -> BOOL {
    if fdw_reason == DLL_PROCESS_ATTACH {
        DLL_HMODULE.store(hinst_dll.0 as isize, Ordering::Release);
    }
    BOOL(1)
}

#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        if ppv.is_null() {
            return E_POINTER;
        }
        *ppv = std::ptr::null_mut();
        if rclsid.is_null() || riid.is_null() {
            return E_POINTER;
        }
        if *rclsid != CLSID_STARLIGHT {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        let factory: IClassFactory = StarlightClassFactory.into();
        factory.query(riid, ppv)
    }))
    .unwrap_or(E_FAIL)
}

#[no_mangle]
pub unsafe extern "system" fn DllCanUnloadNow() -> HRESULT {
    // 恒返回 S_FALSE，防止宿主在卸载窗口期触发后台线程/COM 竞态崩溃
    S_FALSE
}

#[no_mangle]
pub unsafe extern "system" fn DllRegisterServer() -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        let hmod = HMODULE(DLL_HMODULE.load(Ordering::Acquire) as *mut _);
        match register_server(hmod) {
            Ok(()) => S_OK,
            Err(e) => e.code(),
        }
    }))
    .unwrap_or(E_FAIL)
}

#[no_mangle]
pub unsafe extern "system" fn DllUnregisterServer() -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| match unregister_server() {
        Ok(()) => S_OK,
        Err(e) => e.code(),
    }))
    .unwrap_or(E_FAIL)
}
