//! Maintainer-only signer. Only the public key ships in the Host.
#[path = "../../host/src/private_data.rs"]
mod private_data;

use ring::{
    rand::SystemRandom,
    signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey},
};
use std::{
    env, fs,
    io::{self, Read, Write},
    path::PathBuf,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let action = args.next().ok_or("expected init, sign or verify")?;
    let public = PathBuf::from(args.next().ok_or("missing public-key path")?);
    if action == "verify" {
        let signature = fs::read(args.next().ok_or("missing signature file")?)?;
        let mut message = Vec::new();
        io::stdin().read_to_end(&mut message)?;
        UnparsedPublicKey::new(&ED25519, fs::read(public)?)
            .verify(&message, &signature)
            .map_err(|_| "invalid official catalog signature")?;
        return Ok(());
    }
    let dir = PathBuf::from(env::var_os("LOCALAPPDATA").ok_or("missing LocalAppData")?)
        .join("LesPortalPublisher");
    let key = dir.join("catalog-key.dpapi");
    if action == "init" {
        if public.try_exists()? || key.try_exists()? {
            return Err("refusing to replace an existing catalog key".into());
        }
        fs::create_dir_all(dir)?;
        let doc = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
            .map_err(|_| "key generation failed")?;
        let pair = Ed25519KeyPair::from_pkcs8(doc.as_ref()).map_err(|_| "invalid key")?;
        let encrypted = private_data::seal(doc.as_ref())?;
        let mut file = fs::File::create_new(key)?;
        file.write_all(&encrypted)?;
        file.sync_all()?;
        fs::File::create_new(public)?.write_all(pair.public_key().as_ref())?;
        return Ok(());
    }
    if action != "sign" {
        return Err("expected init, sign or verify".into());
    }
    let private = private_data::open(&fs::read(key)?)?;
    let pair = Ed25519KeyPair::from_pkcs8(&private).map_err(|_| "invalid key")?;
    if pair.public_key().as_ref() != fs::read(public)? {
        return Err("key does not match this Host".into());
    }
    let mut message = Vec::new();
    io::stdin().read_to_end(&mut message)?;
    io::stdout().write_all(pair.sign(&message).as_ref())?;
    Ok(())
}
