//! TSF COM CLSID、语言 Profile 与能力类别的注册与注销（DllRegisterServer / DllUnregisterServer）

use starlight_protocol::{CLSID_STARLIGHT_PARTS, CLSID_STARLIGHT_STR, PROFILE_STARLIGHT_PARTS};
use windows::core::{Error, GUID, HRESULT, HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    BOOL, E_INVALIDARG, ERROR_FILE_NOT_FOUND, ERROR_KEY_DELETED, ERROR_NOT_FOUND,
    ERROR_PATH_NOT_FOUND, HMODULE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE,
    KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::Win32::UI::Input::KeyboardAndMouse::HKL;
use windows::Win32::UI::TextServices::{
    CLSID_TF_CategoryMgr, CLSID_TF_InputProcessorProfiles, GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT,
    GUID_TFCAT_TIPCAP_INPUTMODECOMPARTMENT, GUID_TFCAT_TIPCAP_SYSTRAYSUPPORT,
    GUID_TFCAT_TIP_KEYBOARD, ITfCategoryMgr, ITfInputProcessorProfileMgr,
};

pub const LANGID_ZH_CN: u16 = 0x0804;

pub const CLSID_STARLIGHT: GUID = GUID::from_values(
    CLSID_STARLIGHT_PARTS.0,
    CLSID_STARLIGHT_PARTS.1,
    CLSID_STARLIGHT_PARTS.2,
    CLSID_STARLIGHT_PARTS.3,
);

pub const PROFILE_STARLIGHT: GUID = GUID::from_values(
    PROFILE_STARLIGHT_PARTS.0,
    PROFILE_STARLIGHT_PARTS.1,
    PROFILE_STARLIGHT_PARTS.2,
    PROFILE_STARLIGHT_PARTS.3,
);

const CATEGORIES: [GUID; 4] = [
    GUID_TFCAT_TIP_KEYBOARD,
    GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT,
    GUID_TFCAT_TIPCAP_SYSTRAYSUPPORT,
    GUID_TFCAT_TIPCAP_INPUTMODECOMPARTMENT,
];

fn module_path_utf16(hmod: HMODULE) -> windows::core::Result<Vec<u16>> {
    let mut buf = vec![0u16; 1024];
    let len = unsafe { GetModuleFileNameW(hmod, &mut buf) } as usize;
    if len == 0 || len >= buf.len() {
        return Err(windows::core::Error::from_win32());
    }
    buf.truncate(len);
    Ok(buf)
}

fn write_reg_sz(root: HKEY, subkey: &str, name: Option<&str>, value: &str) -> windows::core::Result<()> {
    let sub_h = HSTRING::from(subkey);
    let mut hkey = HKEY::default();
    let st = unsafe {
        RegCreateKeyExW(
            root,
            PCWSTR(sub_h.as_ptr()),
            0,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
    };
    if st.is_err() {
        return Err(windows::core::Error::from(st));
    }

    let val_wide: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
    let val_bytes =
        unsafe { std::slice::from_raw_parts(val_wide.as_ptr() as *const u8, val_wide.len() * 2) };
    let name_h = name.map(HSTRING::from);
    let name_ptr = match &name_h {
        Some(h) => PCWSTR(h.as_ptr()),
        None => PCWSTR::null(),
    };
    let st2 = unsafe { RegSetValueExW(hkey, name_ptr, 0, REG_SZ, Some(val_bytes)) };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if st2.is_err() {
        return Err(windows::core::Error::from(st2));
    }
    Ok(())
}

pub fn register_server(hmod: HMODULE) -> windows::core::Result<()> {
    let dll_path_u16 = module_path_utf16(hmod)?;
    let dll_path = String::from_utf16_lossy(&dll_path_u16);

    let clsid_key = format!(r"Software\Classes\CLSID\{CLSID_STARLIGHT_STR}");
    let inproc_key = format!(r"{clsid_key}\InprocServer32");
    write_reg_sz(HKEY_LOCAL_MACHINE, &clsid_key, None, "星光输入法 · 汽水晴空")?;
    write_reg_sz(HKEY_LOCAL_MACHINE, &inproc_key, None, &dll_path)?;
    write_reg_sz(HKEY_LOCAL_MACHINE, &inproc_key, Some("ThreadingModel"), "Apartment")?;

    let com_hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let com_init_ok = com_hr.is_ok();

    let res = (|| -> windows::core::Result<()> {
        let profile_mgr: ITfInputProcessorProfileMgr =
            unsafe { CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER)? };
        let desc: Vec<u16> = "星光输入法 · 汽水晴空".encode_utf16().collect();
        unsafe {
            profile_mgr.RegisterProfile(
                &CLSID_STARLIGHT,
                LANGID_ZH_CN,
                &PROFILE_STARLIGHT,
                &desc,
                &dll_path_u16,
                0,
                HKL::default(),
                0,
                BOOL(1),
                0,
            )?;
        }

        let cat_mgr: ITfCategoryMgr =
            unsafe { CoCreateInstance(&CLSID_TF_CategoryMgr, None, CLSCTX_INPROC_SERVER)? };
        for cat in &CATEGORIES {
            unsafe {
                cat_mgr.RegisterCategory(&CLSID_STARLIGHT, cat, &CLSID_STARLIGHT)?;
            }
        }
        Ok(())
    })();

    if com_init_ok {
        unsafe { CoUninitialize() };
    }
    res
}

fn is_already_cleaned_error(err: &Error) -> bool {
    let hr = err.code();
    hr == E_INVALIDARG
        || hr == HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0)
        || hr == HRESULT::from_win32(ERROR_PATH_NOT_FOUND.0)
        || hr == HRESULT::from_win32(ERROR_NOT_FOUND.0)
        || hr == HRESULT::from_win32(ERROR_KEY_DELETED.0)
}

fn record_first_error(slot: &mut Option<Error>, result: windows::core::Result<()>) {
    if let Err(err) = result {
        if !is_already_cleaned_error(&err) && slot.is_none() {
            *slot = Some(err);
        }
    }
}

pub fn unregister_server() -> windows::core::Result<()> {
    let com_hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let com_init_ok = com_hr.is_ok();
    let mut first_err: Option<Error> = None;

    unsafe {
        match CoCreateInstance::<_, ITfCategoryMgr>(&CLSID_TF_CategoryMgr, None, CLSCTX_INPROC_SERVER) {
            Ok(cat_mgr) => {
                for cat in &CATEGORIES {
                    let res = cat_mgr.UnregisterCategory(&CLSID_STARLIGHT, cat, &CLSID_STARLIGHT);
                    record_first_error(&mut first_err, res);
                }
            }
            Err(err) => record_first_error(&mut first_err, Err(err)),
        }
        match CoCreateInstance::<_, ITfInputProcessorProfileMgr>(
            &CLSID_TF_InputProcessorProfiles,
            None,
            CLSCTX_INPROC_SERVER,
        ) {
            Ok(profile_mgr) => {
                let res = profile_mgr.UnregisterProfile(
                    &CLSID_STARLIGHT,
                    LANGID_ZH_CN,
                    &PROFILE_STARLIGHT,
                    0,
                );
                record_first_error(&mut first_err, res);
            }
            Err(err) => record_first_error(&mut first_err, Err(err)),
        }
    }

    if com_init_ok {
        unsafe { CoUninitialize() };
    }

    let clsid_key = HSTRING::from(format!(r"Software\Classes\CLSID\{CLSID_STARLIGHT_STR}"));
    let delete_status = unsafe { RegDeleteTreeW(HKEY_LOCAL_MACHINE, PCWSTR(clsid_key.as_ptr())) };
    if delete_status.0 != 0 {
        let err = Error::from_hresult(HRESULT::from_win32(delete_status.0));
        record_first_error(&mut first_err, Err(err));
    }

    match first_err {
        Some(err) => Err(err),
        None => Ok(()),
    }
}
