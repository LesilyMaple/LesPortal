mod native;

use std::{
    collections::{HashMap, HashSet},
    path::Path,
    ptr::null,
    rc::Rc,
    sync::Arc,
};
use windows::{
    Win32::{
        Media::Audio::{
            AudioSessionStateActive, Endpoints::IAudioEndpointVolume, IMMDevice,
            IMMDeviceEnumerator, MMDeviceEnumerator, eMultimedia, eRender,
        },
        System::Com::{CLSCTX_ALL, CoCreateInstance},
    },
    core::Result as WinResult,
};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Target {
    device: String,
    group: Group,
    // An earlier UI event must never address a replacement process with a recycled PID.
    instances: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Group {
    Master,
    System,
    Process(u32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub target: Rc<Target>,
    pub name: String,
    pub exe_path: Option<Arc<Path>>,
    pub system: bool,
    pub volume: u8,
    pub muted: bool,
    pub volume_writable: bool,
    pub mute_writable: bool,
    // A group's displayed level and mute icon are summaries. They can only
    // confirm a previous write if every live session agrees.
    pub volume_consistent: bool,
    pub mute_consistent: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub device_name: String,
    pub master: Option<Row>,
    pub apps: Vec<Row>,
    pub sessions_available: bool,
}

#[derive(Clone, Copy)]
pub enum Change {
    Volume(u8),
    Mute(bool),
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct AudioIssue {
    pub step: &'static str,
    pub hresult: i32,
}

#[derive(Default)]
struct Diagnostics {
    seen: HashSet<AudioIssue>,
    pending: Vec<AudioIssue>,
}

impl Diagnostics {
    fn read<T>(&mut self, step: &'static str, result: WinResult<T>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(error) => {
                let issue = AudioIssue {
                    step,
                    hresult: error.code().0,
                };
                if self.seen.insert(issue) {
                    self.pending.push(issue);
                }
                None
            }
        }
    }
}

#[derive(Default)]
pub struct AudioMixer {
    diagnostics: Diagnostics,
    // Names live for one mixer window. Session order can change on every poll.
    unknown_labels: HashMap<u32, usize>,
    // Keys are scoped to the current endpoint and pruned when a session exits.
    failed_volumes: HashSet<String>,
    last_device: Option<String>,
    enumerator: Option<IMMDeviceEnumerator>,
    // Drop the enumerator before releasing our reference to the apartment.
    apartment: Option<native::Apartment>,
}

impl AudioMixer {
    pub fn take_issues(&mut self) -> Vec<AudioIssue> {
        std::mem::take(&mut self.diagnostics.pending)
    }

    fn default_device(&mut self) -> Option<(String, IMMDevice)> {
        if self.apartment.is_none() {
            self.apartment = Some(
                self.diagnostics
                    .read("initialize_audio_com", native::Apartment::enter())?,
            );
        }
        if self.enumerator.is_none() {
            self.enumerator = self.diagnostics.read("create_device_enumerator", unsafe {
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
            });
        }
        let device = self
            .diagnostics
            .read("get_default_multimedia_endpoint", unsafe {
                self.enumerator
                    .as_ref()?
                    .GetDefaultAudioEndpoint(eRender, eMultimedia)
            });
        let Some(device) = device else {
            // Recover if the Windows Audio service restarted under this enumerator.
            self.enumerator = None;
            return None;
        };
        let id = self.diagnostics.read(
            "get_endpoint_id",
            unsafe { device.GetId() }.and_then(native::owned_string),
        )?;
        Some((id, device))
    }

    pub fn refresh(&mut self, execution: &str, previous: &Snapshot) -> Snapshot {
        let Some((id, device)) = self.default_device() else {
            self.failed_volumes.clear();
            self.last_device = None;
            return Snapshot {
                device_name: "无可用输出设备".into(),
                ..Snapshot::default()
            };
        };
        if self.last_device.as_ref() != Some(&id) {
            self.failed_volumes.clear();
            self.last_device = Some(id.clone());
        }
        let device_name = self
            .diagnostics
            .read("read_endpoint_name", native::friendly_name(&device))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "默认输出设备".into());
        let master = self.master(&id, &device, previous.master.as_ref());
        let groups = native::active_sessions(&device, None, &mut self.diagnostics);
        let sessions_available = groups.is_some();
        // Match the whole endpoint and sorted session list before reusing a
        // target. A reused PID alone must never carry over a path or control.
        let previous: HashMap<_, _> = previous
            .apps
            .iter()
            .map(|row| (row.target.group, row))
            .collect();
        let mut apps = Vec::with_capacity(groups.as_ref().map_or(0, HashMap::len));
        for (group, mut sessions) in groups.into_iter().flatten() {
            sessions.sort_by(|a, b| a.id.cmp(&b.id));
            let cached = previous.get(&group).filter(|row| {
                row.target.device == id
                    && row
                        .target
                        .instances
                        .iter()
                        .eq(sessions.iter().map(|s| &s.id))
            });
            let exe_path = match group {
                Group::Process(pid) => {
                    cached.map(|row| row.exe_path.clone()).unwrap_or_else(|| {
                        self.diagnostics
                            .read("query_audio_process_path", native::process_path(pid))
                            .map(Arc::from)
                    })
                }
                _ => None,
            };
            let name = match group {
                Group::Process(pid) => exe_path
                    .as_deref()
                    .and_then(|p| p.file_stem())
                    .map(|name| name.to_string_lossy().into_owned())
                    .or_else(|| sessions.iter().find_map(|session| session.display_name()))
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| {
                        let next = self.unknown_labels.len() + 1;
                        let number = self.unknown_labels.entry(pid).or_insert_with(|| {
                            crate::diagnostics::unknown_app(execution, pid, next);
                            next
                        });
                        format!("未知应用 {number}")
                    }),
                _ => "系统声音".into(),
            };
            let mut observed_volume = None;
            let mut writable_volume = None;
            let mut mute = None;
            let mut volume_consistent = true;
            let mut mute_consistent = true;
            for session in &sessions {
                // A failed write excludes this stream from further writes, not
                // from confirming a later change made by the application itself.
                let level = self
                    .diagnostics
                    .read("read_session_volume", unsafe {
                        session.volume.GetMasterVolume()
                    })
                    .map(percent);
                volume_consistent &=
                    level.is_some() && observed_volume.is_none_or(|v| Some(v) == level);
                observed_volume = observed_volume.or(level);
                if !self.failed_volumes.contains(&session.id) {
                    writable_volume = writable_volume.or(level);
                }
                if let Some(value) = self
                    .diagnostics
                    .read("read_session_mute", unsafe { session.volume.GetMute() })
                {
                    mute_consistent &= mute.is_none_or(|m| m == value.as_bool());
                    mute = Some(mute.unwrap_or(true) && value.as_bool());
                } else {
                    mute_consistent = false;
                }
            }
            let target = match cached {
                Some(row) => row.target.clone(),
                None => Rc::new(Target {
                    device: id.clone(),
                    group,
                    instances: sessions.into_iter().map(|session| session.id).collect(),
                }),
            };
            apps.push(Row {
                target,
                name,
                exe_path,
                system: group == Group::System,
                volume: writable_volume.or(observed_volume).unwrap_or_default(),
                muted: mute.unwrap_or_default(),
                volume_writable: writable_volume.is_some(),
                mute_writable: mute.is_some(),
                volume_consistent,
                mute_consistent,
            });
        }
        if !self.failed_volumes.is_empty() {
            let active: HashSet<_> = apps.iter().flat_map(|row| &row.target.instances).collect();
            self.failed_volumes.retain(|id| active.contains(id));
        }
        apps.sort_by_cached_key(|row| (!row.system, row.name.to_lowercase(), row.target.group));
        Snapshot {
            device_name,
            master,
            apps,
            sessions_available,
        }
    }

    fn master(&mut self, id: &str, device: &IMMDevice, previous: Option<&Row>) -> Option<Row> {
        let endpoint = self.endpoint(device)?;
        let volume = self.diagnostics.read("read_endpoint_volume", unsafe {
            endpoint.GetMasterVolumeLevelScalar()
        });
        let mute = self
            .diagnostics
            .read("read_endpoint_mute", unsafe { endpoint.GetMute() });
        Some(Row {
            target: previous
                .filter(|row| row.target.device == id)
                .map(|row| row.target.clone())
                .unwrap_or_else(|| {
                    Rc::new(Target {
                        device: id.to_owned(),
                        group: Group::Master,
                        instances: vec![],
                    })
                }),
            name: "主音量".into(),
            exe_path: None,
            system: false,
            volume: percent(volume.unwrap_or_default()),
            muted: mute.is_some_and(|v| v.as_bool()),
            volume_writable: volume.is_some(),
            mute_writable: mute.is_some(),
            volume_consistent: volume.is_some(),
            mute_consistent: mute.is_some(),
        })
    }

    fn endpoint(&mut self, device: &IMMDevice) -> Option<IAudioEndpointVolume> {
        self.diagnostics.read("activate_endpoint_volume", unsafe {
            device.Activate(CLSCTX_ALL, None)
        })
    }

    fn still_default(&mut self, target: &Target) -> bool {
        self.default_device()
            .is_some_and(|(id, _)| id == target.device)
    }

    pub fn write(&mut self, target: &Target, change: Change) -> bool {
        let Some((id, device)) = self.default_device() else {
            return false;
        };
        if id != target.device {
            return false;
        }
        match target.group {
            Group::Master => {
                let Some(endpoint) = self.endpoint(&device) else {
                    return false;
                };
                if !self.still_default(target) {
                    return false;
                }
                let (step, result) = unsafe {
                    match change {
                        Change::Volume(level) => (
                            "set_endpoint_volume",
                            endpoint.SetMasterVolumeLevelScalar(scalar(level), null()),
                        ),
                        Change::Mute(value) => {
                            ("set_endpoint_mute", endpoint.SetMute(value, null()))
                        }
                    }
                };
                self.diagnostics.read(step, result).is_some()
            }
            group => {
                let Some(mut groups) =
                    native::active_sessions(&device, Some(group), &mut self.diagnostics)
                else {
                    return false;
                };
                let sessions = groups.remove(&group).unwrap_or_default();
                // New streams of the same live group join the write. A completely
                // replaced group needs a fresh UI event, even when its PID is equal.
                if !sessions
                    .iter()
                    .any(|s| target.instances.binary_search(&s.id).is_ok())
                {
                    return false;
                }
                let mut complete = true;
                for session in sessions {
                    if !self.still_default(target) {
                        return false;
                    }
                    let state = self.diagnostics.read("recheck_session_state", unsafe {
                        session.control.GetState()
                    });
                    if state != Some(AudioSessionStateActive) {
                        complete = false;
                        continue;
                    }
                    match change {
                        Change::Volume(level) if !self.failed_volumes.contains(&session.id) => {
                            if self
                                .diagnostics
                                .read("set_session_volume", unsafe {
                                    session.volume.SetMasterVolume(scalar(level), null())
                                })
                                .is_none()
                            {
                                complete = false;
                                self.failed_volumes.insert(session.id);
                            }
                        }
                        Change::Volume(_) => complete = false,
                        Change::Mute(value) => {
                            complete &= self
                                .diagnostics
                                .read("set_session_mute", unsafe {
                                    session.volume.SetMute(value, null())
                                })
                                .is_some();
                        }
                    }
                }
                complete
            }
        }
    }
}

fn percent(value: f32) -> u8 {
    (value.clamp(0., 1.) * 100.).round() as u8
}

fn scalar(value: u8) -> f32 {
    f32::from(value.min(100)) / 100.
}
