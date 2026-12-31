//! Windows CNG. The compiler only opens the non-exportable builder key.
//! Policy approval uses a different private key outside the build pipeline.
use std::{io, ptr::null};

const POLICY: &str = include_str!("../ui.policy");
const REVIEWER: &str = include_str!("reviewer.pub");
fn invalid() -> io::Error {
    io::Error::other("error[UI020] 无效的签名、构建身份或审批记录")
}
fn wide(name: &str) -> Vec<u16> {
    name.encode_utf16().chain([0]).collect()
}
fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}
fn decode<const N: usize>(s: &str) -> io::Result<[u8; N]> {
    if s.len() != N * 2 || !s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(invalid());
    }
    let mut buffer = [0u8; N];
    for (i, byte) in buffer.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).map_err(|_| invalid())?;
    }
    Ok(buffer)
}
#[link(name = "bcrypt")]
unsafe extern "system" {
    fn BCryptOpenAlgorithmProvider(
        handle: *mut usize,
        name: *const u16,
        provider: *const u16,
        flags: u32,
    ) -> i32;
    fn BCryptCloseAlgorithmProvider(h: usize, flags: u32) -> i32;
    fn BCryptHash(
        h: usize,
        secret: *const u8,
        n: u32,
        data: *const u8,
        size: u32,
        output: *mut u8,
        len: u32,
    ) -> i32;
    fn BCryptImportKeyPair(
        h: usize,
        import: usize,
        kind: *const u16,
        key: *mut usize,
        bytes: *const u8,
        len: u32,
        flags: u32,
    ) -> i32;
    fn BCryptVerifySignature(
        key: usize,
        pad: *const u8,
        hash: *const u8,
        len: u32,
        sig: *const u8,
        n: u32,
        flags: u32,
    ) -> i32;
    fn BCryptDestroyKey(key: usize) -> i32;
}

struct Algorithm(usize);
impl Algorithm {
    fn open(name: &str) -> io::Result<Self> {
        let mut handle = 0;
        // SAFETY: terminated strings and valid output pointer. Drop owns a successful handle.
        if unsafe { BCryptOpenAlgorithmProvider(&mut handle, wide(name).as_ptr(), null(), 0) } != 0
        {
            return Err(invalid());
        }
        Ok(Self(handle))
    }
}
impl Drop for Algorithm {
    fn drop(&mut self) {
        unsafe {
            BCryptCloseAlgorithmProvider(self.0, 0);
        }
    }
}
fn hash(data: &[u8]) -> io::Result<[u8; 32]> {
    let alg = Algorithm::open("SHA256")?;
    let mut bytes = [0u8; 32];
    let n = u32::try_from(data.len()).map_err(|_| invalid())?;
    // SAFETY: all buffers live for this synchronous hash operation.
    if unsafe { BCryptHash(alg.0, null(), 0, data.as_ptr(), n, bytes.as_mut_ptr(), 32) } != 0 {
        return Err(invalid());
    }
    Ok(bytes)
}
pub fn digest(data: &[u8]) -> io::Result<String> {
    Ok(hex(&hash(data)?))
}

pub fn verify(key: &str, payload: &str, signature: &str) -> io::Result<()> {
    let public = decode::<72>(key)?;
    let raw = decode::<64>(signature)?;
    let sha = hash(payload.as_bytes())?;
    let provider = Algorithm::open("ECDSA_P256")?;
    let mut h = 0;
    // SAFETY: fixed-size, validated P-256 blobs; the imported handle never escapes.
    unsafe {
        if BCryptImportKeyPair(
            provider.0,
            0,
            wide("ECCPUBLICBLOB").as_ptr(),
            &mut h,
            public.as_ptr(),
            72,
            0,
        ) != 0
        {
            return Err(invalid());
        }
        let status = BCryptVerifySignature(h, null(), sha.as_ptr(), 32, raw.as_ptr(), 64, 0);
        BCryptDestroyKey(h);
        if status != 0 {
            return Err(invalid());
        }
    }
    Ok(())
}

pub struct Policy {
    pub digest: String,
    pub publisher: &'static str,
}

pub fn policy() -> io::Result<Policy> {
    let fields: Vec<_> = POLICY.lines().collect();
    if fields.len() != 6
        || !fields[0]
            .strip_prefix("LesPortal.Policy/2/")
            .is_some_and(|s| {
                !s.starts_with('0')
                    && s.len() <= 18
                    && !s.is_empty()
                    && s.bytes().all(|b| b.is_ascii_digit())
            })
    {
        return Err(invalid());
    }
    let body = fields[..5].join("\n") + "\n";
    verify(REVIEWER.trim(), &body, fields[5])
        .map_err(|_| io::Error::other("error[UI019] 规则审批签名无效"))?;
    Ok(Policy {
        digest: digest(body.as_bytes())?,
        publisher: fields[4],
    })
}

/// Validate the installed pair as data, even when Cargo reuses previous outputs.
pub fn verify_driver(dir: &std::path::Path, reviewed: &Policy) -> io::Result<String> {
    use std::{fs, os::windows::fs::MetadataExt};
    let check = || -> io::Result<String> {
        let path = dir.join("lesportal-ui-tools.txt");
        let compiler = dir.join("lesportal-ui-compiler.exe");
        let launcher = dir.join("lesportal-ui-driver.exe");
        for p in [dir, &path, &compiler, &launcher] {
            if fs::symlink_metadata(p)?.file_attributes() & 0x400 != 0 {
                return Err(invalid());
            }
        }
        if fs::metadata(&path)?.len() > 2048 {
            return Err(invalid());
        }
        let text = fs::read_to_string(path)?;
        let fields: Vec<_> = text.lines().collect();
        if fields.len() != 6
            || fields[0] != "LesPortal.Tools/1"
            || fields[1] != reviewed.digest
            || fields[2] != digest(&fs::read(compiler)?)?
            || fields[3] != digest(&fs::read(launcher)?)?
            || fields[4] != Builder::open()?.public()?
        {
            return Err(invalid());
        }
        verify(fields[4], &(fields[..5].join("\n") + "\n"), fields[5])?;
        Ok(fields[3].to_owned())
    };
    check().map_err(|e| {
        io::Error::other(format!(
            "error[UI019] 编译器或包装器证明无效，请重新运行 Prepare.ps1 · {e}"
        ))
    })
}

// Lengths/character sets are checked before constructing the canonical record.
pub fn payload(fields: [&str; 9]) -> io::Result<String> {
    let [
        package,
        bin,
        exe,
        inputs,
        policy,
        compiler,
        driver,
        arguments,
        key,
    ] = fields;
    if [package, bin].iter().any(|v| {
        v.is_empty()
            || !v
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    }) {
        return Err(invalid());
    }
    for v in [exe, inputs, policy, compiler, driver, arguments] {
        decode::<32>(v)?;
    }
    decode::<72>(key)?;
    Ok(format!(
        "LesPortal.Build/4\n{}\nUI018=pass\n",
        fields.join("\n")
    ))
}

#[link(name = "ncrypt")]
unsafe extern "system" {
    fn NCryptOpenStorageProvider(out: *mut usize, name: *const u16, flags: u32) -> i32;
    fn NCryptOpenKey(h: usize, key: *mut usize, name: *const u16, spec: u32, flags: u32) -> i32;
    fn NCryptExportKey(
        h: usize,
        export: usize,
        kind: *const u16,
        params: *const u8,
        buf: *mut u8,
        n: u32,
        len: *mut u32,
        flags: u32,
    ) -> i32;
    #[allow(dead_code)]
    fn NCryptSignHash(
        h: usize,
        pad: *const u8,
        hash: *const u8,
        n: u32,
        sig: *mut u8,
        size: u32,
        len: *mut u32,
        flags: u32,
    ) -> i32;
    fn NCryptFreeObject(h: usize) -> i32;
}
pub struct Builder {
    key: usize,
    provider: usize,
}
impl Drop for Builder {
    fn drop(&mut self) {
        unsafe {
            NCryptFreeObject(self.key);
            NCryptFreeObject(self.provider);
        }
    }
}
impl Builder {
    pub fn open() -> io::Result<Self> {
        let (mut provider, mut key) = (0, 0);
        // SAFETY: both handles belong to the current user and are released on every path.
        unsafe {
            if NCryptOpenStorageProvider(
                &mut provider,
                wide("Microsoft Software Key Storage Provider").as_ptr(),
                0,
            ) != 0
            {
                return Err(invalid());
            }
            if NCryptOpenKey(
                provider,
                &mut key,
                wide("LesPortal.UI.Builder.v1").as_ptr(),
                0,
                0x40,
            ) != 0
            {
                NCryptFreeObject(provider);
                return Err(io::Error::other(
                    "error[UI020] 无可用构建密钥，请先运行 Prepare.ps1",
                ));
            }
        }
        Ok(Self { key, provider })
    }
    pub fn public(&self) -> io::Result<String> {
        let mut bytes = [0u8; 72];
        let mut n = 0;
        // SAFETY: the ECDSA public blob has an 8-byte header followed by two 32-byte coordinates.
        if unsafe {
            NCryptExportKey(
                self.key,
                0,
                wide("ECCPUBLICBLOB").as_ptr(),
                null(),
                bytes.as_mut_ptr(),
                72,
                &mut n,
                0,
            )
        } != 0
            || n != 72
        {
            return Err(invalid());
        }
        Ok(hex(&bytes))
    }
    #[allow(dead_code)]
    pub fn sign(&self, payload: &str) -> io::Result<String> {
        let sha = hash(payload.as_bytes())?;
        let mut bytes = [0u8; 64];
        let mut n = 0;
        // SAFETY: fixed-size SHA-256 digest and P-256 signature, synchronous call. No UI.
        if unsafe {
            NCryptSignHash(
                self.key,
                null(),
                sha.as_ptr(),
                32,
                bytes.as_mut_ptr(),
                64,
                &mut n,
                0x40,
            )
        } != 0
            || n != 64
        {
            return Err(invalid());
        }
        Ok(hex(&bytes))
    }
}
