use super::{Child, PreviewStream, RgbaImage};
use std::{
    env, fs,
    io::{self, BufRead, BufReader, Write},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    process::Command,
    sync::mpsc,
    thread,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{ERROR_SHARING_VIOLATION, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Storage::FileSystem::FILE_SHARE_READ,
    System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
};

const LOCK_ARGUMENT: &str = "lesportal-preview-test-file=";
const PID_PREFIX: &str = "preview-test-pid=";

#[test]
#[ignore = "child process fixture for release_waits_for_decoder_and_readers"]
fn hold_preview_file() {
    // The parent passes its private filename in a libtest --skip filter, so it
    // reaches this child without mutating the parent process's environment.
    let Some(path) = env::args().find_map(|s| s.strip_prefix(LOCK_ARGUMENT).map(str::to_owned))
    else {
        return;
    };
    let _locked_file = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)
        .unwrap();
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "\n{PID_PREFIX}{}", std::process::id()).unwrap();
    stdout.flush().unwrap();
    thread::sleep(Duration::from_secs(60));
}

#[test]
fn release_waits_for_decoder_and_readers() {
    let temporary = tempfile::tempdir().unwrap();
    let movie = temporary.path().join("recording.mp4");
    fs::write(&movie, b"preview test fixture").unwrap();
    let mut command = Command::new(env::current_exe().unwrap());
    command.args([
        "--ignored",
        "--exact",
        "media::preview::tests::hold_preview_file",
        "--nocapture",
        "--skip",
    ]);
    command.arg(format!("{LOCK_ARGUMENT}{}", movie.to_str().unwrap()));

    let (frames, rx) = mpsc::sync_channel(1);
    let (ready, pid) = mpsc::channel();
    let (reader_done, did_disconnect) = mpsc::channel();
    let child = Child::spawn_with_output(&command, move |pipe| {
        thread::spawn(move || {
            for line in BufReader::new(pipe).lines() {
                let line = line?;
                if let Some(pid) = line.strip_prefix(PID_PREFIX) {
                    let frame = RgbaImage::new(1, 1);
                    frames.send(frame.clone()).unwrap();
                    let Err(mpsc::TrySendError::Full(pending)) = frames.try_send(frame) else {
                        panic!("expected the pending frame to block");
                    };
                    ready.send(pid.parse::<u32>().unwrap()).unwrap();
                    reader_done.send(frames.send(pending).is_err()).unwrap();
                    return Ok(Vec::new());
                }
            }
            Err(io::Error::other("fixture exited before locking the MP4"))
        })
    })
    .unwrap();
    let pid = pid.recv_timeout(Duration::from_secs(15)).unwrap();
    // Keep a separate handle so the postcondition checks the same process even
    // after release closes its handle or Windows reuses the PID.
    let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    assert!(!process.is_null(), "{}", io::Error::last_os_error());
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    assert_eq!(
        unsafe { WaitForSingleObject(process.as_raw_handle(), 0) },
        WAIT_TIMEOUT
    );
    assert_eq!(
        fs::remove_file(&movie).unwrap_err().raw_os_error(),
        Some(ERROR_SHARING_VIOLATION as i32)
    );

    let (completed, result) = mpsc::channel();
    let release_thread = thread::spawn(move || {
        let mut active = Some(PreviewStream {
            rx,
            child: Some(child),
        });
        PreviewStream::release(&mut active).unwrap();
        assert_eq!(
            unsafe { WaitForSingleObject(process.as_raw_handle(), 0) },
            WAIT_OBJECT_0
        );
        fs::remove_file(movie).expect("the MP4 must be deletable on return");
        assert_eq!(did_disconnect.try_recv(), Ok(true));
        assert!(active.is_none());
        PreviewStream::release(&mut active).unwrap();
        completed.send(()).unwrap();
    });
    result
        .recv_timeout(Duration::from_secs(15))
        .expect("preview release did not complete");
    release_thread.join().unwrap();
}
