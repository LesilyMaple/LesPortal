use std::{
    collections::HashMap, ffi::OsString, marker::PhantomData, os::windows::ffi::OsStringExt,
    path::PathBuf, rc::Rc,
};
use windows::{
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Foundation::{CloseHandle, E_UNEXPECTED, RPC_E_CHANGED_MODE, S_OK},
        Media::Audio::{
            AudioSessionStateActive, IAudioSessionControl, IAudioSessionControl2,
            IAudioSessionManager2, IMMDevice, ISimpleAudioVolume,
        },
        System::{
            Com::{
                CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree,
                CoUninitialize, STGM_READ,
            },
            Threading::{
                OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                QueryFullProcessImageNameW,
            },
        },
    },
    core::{BSTR, Error, Interface, PWSTR, Result},
};

use super::{Diagnostics, Group};

pub(super) struct Apartment {
    owns_initialization: bool,
    _thread: PhantomData<Rc<()>>,
}

impl Apartment {
    pub fn enter() -> Result<Self> {
        let result = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        // GPUI may already have initialized this thread using the other apartment model.
        if result != RPC_E_CHANGED_MODE {
            result.ok()?;
        }
        Ok(Self {
            owns_initialization: result.is_ok(),
            _thread: PhantomData,
        })
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.owns_initialization {
            unsafe { CoUninitialize() }
        }
    }
}

// Used only with strings returned by IMMDevice and IAudioSessionControl[2].
pub(super) fn owned_string(value: PWSTR) -> Result<String> {
    if value.is_null() {
        return Err(Error::from_hresult(E_UNEXPECTED));
    }
    let text = unsafe { String::from_utf16_lossy(value.as_wide()) };
    unsafe { CoTaskMemFree(Some(value.as_ptr().cast())) };
    Ok(text)
}

pub(super) fn friendly_name(device: &IMMDevice) -> Result<String> {
    let properties = unsafe { device.OpenPropertyStore(STGM_READ) }?;
    let value = unsafe { properties.GetValue(&PKEY_Device_FriendlyName) }?;
    Ok(BSTR::try_from(&value)?.to_string())
}

pub(super) fn process_path(pid: u32) -> Result<PathBuf> {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }?;
    let mut buffer = vec![0u16; 32768];
    let mut len = buffer.len() as u32;
    let result = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut len,
        )
    };
    let _ = unsafe { CloseHandle(process) };
    result?;
    Ok(OsString::from_wide(&buffer[..len as usize]).into())
}

pub(super) struct Session {
    pub id: String,
    pub control: IAudioSessionControl,
    pub volume: ISimpleAudioVolume,
}

impl Session {
    pub fn display_name(&self) -> Option<String> {
        unsafe { self.control.GetDisplayName() }
            .and_then(owned_string)
            .ok()
            .filter(|name| !name.trim().is_empty() && !name.starts_with('@'))
    }
}

pub(super) fn active_sessions(
    device: &IMMDevice,
    filter: Option<Group>,
    diagnostics: &mut Diagnostics,
) -> Option<HashMap<Group, Vec<Session>>> {
    let manager: IAudioSessionManager2 = diagnostics.read("activate_session_manager", unsafe {
        device.Activate(CLSCTX_ALL, None)
    })?;
    let list = diagnostics.read("get_session_enumerator", unsafe {
        manager.GetSessionEnumerator()
    })?;
    let count = diagnostics.read("get_session_count", unsafe { list.GetCount() })?;
    let mut groups = HashMap::<_, Vec<_>>::new();
    for index in 0..count {
        let control = diagnostics.read("get_session_control", unsafe { list.GetSession(index) });
        if let Some((group, session)) = control.and_then(|c| active_session(c, filter, diagnostics))
        {
            groups.entry(group).or_default().push(session);
        }
    }
    Some(groups)
}

fn active_session(
    control: IAudioSessionControl,
    filter: Option<Group>,
    diagnostics: &mut Diagnostics,
) -> Option<(Group, Session)> {
    if diagnostics.read("get_session_state", unsafe { control.GetState() })?
        != AudioSessionStateActive
    {
        return None;
    }
    let details: IAudioSessionControl2 =
        diagnostics.read("get_session_control2", control.cast())?;
    // IsSystemSoundsSession returns S_FALSE for a normal application (also a success HRESULT).
    let status = unsafe { details.IsSystemSoundsSession() };
    diagnostics.read("get_session_kind", status.ok())?;
    let group = if status == S_OK {
        Group::System
    } else {
        Group::Process(
            diagnostics.read("get_session_process_id", unsafe { details.GetProcessId() })?,
        )
    };
    if filter.is_some_and(|selected| selected != group) {
        return None;
    }
    let id = diagnostics.read(
        "get_session_instance_id",
        unsafe { details.GetSessionInstanceIdentifier() }.and_then(owned_string),
    )?;
    let volume = diagnostics.read("get_session_volume_interface", control.cast())?;
    Some((
        group,
        Session {
            id,
            control,
            volume,
        },
    ))
}
