//! Signs a release `update-manifest.json` using an Ed25519 32-byte hex private key.

use ed25519_dalek::{Signer, SigningKey};
use hearth_launcher::updater::{UpdateManifest, signed_payload};

fn main() {
    let mut args = std::env::args().skip(1);
    let version = args
        .next()
        .expect("usage: sign_manifest <version> <sha256> <download_url> <out_path>");
    let sha256 = args.next().expect("missing sha256");
    let download_url = args.next().expect("missing download_url");
    let out_path = args.next().expect("missing out_path");
    let key_hex =
        std::env::var("HEARTH_UPDATE_PRIVATE_KEY").expect("HEARTH_UPDATE_PRIVATE_KEY not set");

    let key_bytes: [u8; 32] = hex::decode(key_hex.trim())
        .expect("invalid hex private key")
        .try_into()
        .expect("private key must be 32 bytes (64 hex chars)");
    let signing_key = SigningKey::from_bytes(&key_bytes);
    let sig = signing_key.sign(&signed_payload(&version, &sha256, &download_url));

    let manifest = UpdateManifest {
        version,
        download_url,
        sha256,
        signature_hex: hex::encode(sig.to_bytes()),
        release_notes: String::new(),
    };
    let json = serde_json::to_string_pretty(&manifest).expect("serialize manifest");
    std::fs::write(&out_path, json).expect("write manifest file");
}
