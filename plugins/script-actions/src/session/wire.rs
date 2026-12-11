use lesportal_protocol::{
    Frame, Manifest, Message,
    pipe::{client_has_data, connect_client},
    read_frame, write_frame,
};
use std::{env, fs::File, io};

pub(super) fn setting(name: &str) -> io::Result<String> {
    env::var(name).map_err(io::Error::other)
}

pub(super) struct Wire {
    pipe: File,
    pub host_pid: u32,
    runtime: String,
    generation: u64,
    pub manifest: Manifest,
    pub features: Vec<String>,
}

impl Wire {
    pub fn connect() -> io::Result<Self> {
        let host = setting("LESPORTAL_HOST_PID")?
            .parse()
            .map_err(io::Error::other)?;
        let mut wire = Self {
            pipe: connect_client(&setting("LESPORTAL_PIPE_NAME")?, host)?,
            host_pid: host,
            runtime: setting("LESPORTAL_RUNTIME_ID")?,
            generation: setting("LESPORTAL_GENERATION")?
                .parse()
                .map_err(io::Error::other)?,
            manifest: Manifest::parse_embedded(include_bytes!("../../package/manifest.json"))?,
            features: Vec::new(),
        };
        let Message::Hello { host_api, features } = wire.read()? else {
            return Err(io::Error::other("缺少 Host 握手"));
        };
        if !wire.manifest.accepts_host_api(&host_api)?
            || wire
                .manifest
                .required_features
                .iter()
                .any(|f| !features.contains(f))
        {
            return Err(io::Error::other("Host 版本不支持脚本动作"));
        }
        wire.features = features
            .into_iter()
            .filter(|f| {
                wire.manifest.required_features.contains(f)
                    || wire.manifest.optional_features.contains(f)
            })
            .collect();
        wire.send(Message::Register {
            version: wire.manifest.version.clone(),
            actions: wire.manifest.actions.clone(),
            features: wire.features.clone(),
        })?;
        Ok(wire)
    }

    pub fn available(&self) -> io::Result<bool> {
        client_has_data(&self.pipe)
    }

    pub fn read(&mut self) -> io::Result<Message> {
        let frame = read_frame(&mut self.pipe)?;
        frame.validate_session(&self.manifest.plugin_id, &self.runtime, self.generation)?;
        Ok(frame.message)
    }

    pub fn send(&self, message: Message) -> io::Result<()> {
        write_frame(
            &mut &self.pipe,
            &Frame::new(
                &self.manifest.plugin_id,
                &self.runtime,
                self.generation,
                message,
            ),
        )
    }
}
