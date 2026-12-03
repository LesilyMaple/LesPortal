mod native;

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    ptr::null,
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
    pub target: Target,
    pub name: String,
    pub exe_path: Option<PathBuf>,
    pub system: bool,
    pub volume: u8,
    pub muted: bool,
    pub volume_writable: bool,
    pub mute_writable: bool,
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
    // Keys are scoped to the current endpoint and pruned when a session exits.
    failed_volumes: HashSet<String>,
    paths: HashMap<Target, Option<PathBuf>>,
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

    pub fn refresh(&mut self) -> Snapshot {
        let Some((id, device)) = self.default_device() else {
            self.failed_volumes.clear();
            self.paths.clear();
            self.last_device = None;
            return Snapshot {
                device_name: "无可用输出设备".into(),
                ..Snapshot::default()
            };
        };
        if self.last_device.as_ref() != Some(&id) {
            self.failed_volumes.clear();
            self.paths.clear();
            self.last_device = Some(id.clone());
        }
        let device_name = self
            .diagnostics
            .read("read_endpoint_name", native::friendly_name(&device))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "默认输出设备".into());
        let master = self.master(&id, &device);
        let groups = native::active_sessions(&device, None, &mut self.diagnostics);
        let sessions_available = groups.is_some();
        let mut apps = Vec::new();
        let mut active = HashSet::new();
        let mut paths = HashMap::new();
        for (group, mut sessions) in groups.into_iter().flatten() {
            sessions.sort_by(|a, b| a.id.cmp(&b.id));
            let instances: Vec<_> = sessions.iter().map(|session| session.id.clone()).collect();
            active.extend(instances.iter().cloned());
            let target = Target {
                device: id.clone(),
                group,
                instances,
            };
            let exe_path = match group {
                Group::Process(pid) => self.paths.remove(&target).unwrap_or_else(|| {
                    self.diagnostics
                        .read("query_audio_process_path", native::process_path(pid))
                }),
                _ => None,
            };
            let name = match group {
                Group::Process(pid) => exe_path
                    .as_deref()
                    .and_then(|p| p.file_stem())
                    .map(|name| name.to_string_lossy().into_owned())
                    .or_else(|| sessions.iter().find_map(|session| session.display_name()))
                    .unwrap_or_else(|| format!("进程 {pid}")),
                _ => "系统声音".into(),
            };
            let mut volume = None;
            let mut mute = None;
            for session in &sessions {
                if !self.failed_volumes.contains(&session.id) {
                    let level = self.diagnostics.read("read_session_volume", unsafe {
                        session.volume.GetMasterVolume()
                    });
                    if volume.is_none() {
                        volume = level;
                    }
                }
                if let Some(value) = self
                    .diagnostics
                    .read("read_session_mute", unsafe { session.volume.GetMute() })
                {
                    mute = Some(mute.unwrap_or(true) && value.as_bool());
                }
            }
            paths.insert(target.clone(), exe_path.clone());
            apps.push(Row {
                target,
                name,
                exe_path,
                system: group == Group::System,
                volume: percent(volume.unwrap_or_default()),
                muted: mute.unwrap_or_default(),
                volume_writable: volume.is_some(),
                mute_writable: mute.is_some(),
            });
        }
        self.paths = paths;
        self.failed_volumes.retain(|id| active.contains(id));
        apps.sort_by_cached_key(|row| (!row.system, row.name.to_lowercase(), row.target.group));
        Snapshot {
            device_name,
            master,
            apps,
            sessions_available,
        }
    }

    fn master(&mut self, id: &str, device: &IMMDevice) -> Option<Row> {
        let endpoint = self.endpoint(device)?;
        let volume = self.diagnostics.read("read_endpoint_volume", unsafe {
            endpoint.GetMasterVolumeLevelScalar()
        });
        let mute = self
            .diagnostics
            .read("read_endpoint_mute", unsafe { endpoint.GetMute() });
        Some(Row {
            target: Target {
                device: id.to_owned(),
                group: Group::Master,
                instances: vec![],
            },
            name: "主音量".into(),
            exe_path: None,
            system: false,
            volume: percent(volume.unwrap_or_default()),
            muted: mute.is_some_and(|v| v.as_bool()),
            volume_writable: volume.is_some(),
            mute_writable: mute.is_some(),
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
                let mut any = false;
                for session in sessions {
                    if !self.still_default(target) {
                        break;
                    }
                    let state = self.diagnostics.read("recheck_session_state", unsafe {
                        session.control.GetState()
                    });
                    if state != Some(AudioSessionStateActive) {
                        continue;
                    }
                    match change {
                        Change::Volume(level) if !self.failed_volumes.contains(&session.id) => {
                            if self
                                .diagnostics
                                .read("set_session_volume", unsafe {
                                    session.volume.SetMasterVolume(scalar(level), null())
                                })
                                .is_some()
                            {
                                any = true;
                            } else {
                                self.failed_volumes.insert(session.id);
                            }
                        }
                        Change::Volume(_) => {}
                        Change::Mute(value) => {
                            any |= self
                                .diagnostics
                                .read("set_session_mute", unsafe {
                                    session.volume.SetMute(value, null())
                                })
                                .is_some();
                        }
                    }
                }
                any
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
