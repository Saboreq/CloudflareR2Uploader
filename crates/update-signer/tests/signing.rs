//! Signs with keys that .NET made: `Fixtures signing-keys` creates them in `DOTNET_CHECK_DIR/signer`, and
//! `Fixtures verify-signed` checks the manifest this test writes there. CI runs all three on Windows.
#![cfg(windows)]

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const NOTES: &str = "Zażółć — 安全 ✅ \"<&>\"";

fn folder() -> Option<PathBuf> {
    let folder = PathBuf::from(std::env::var_os("DOTNET_CHECK_DIR")?).join("signer");
    folder.join("good.pfx").is_file().then_some(folder)
}

fn signer(arguments: &[&str], password: &str) -> Output {
    let program = std::env::var("SIGNER_EXE");
    Command::new(
        program
            .as_deref()
            .unwrap_or(env!("CARGO_BIN_EXE_update-signer")),
    )
    .args(arguments)
    .env("UPDATE_SIGNER_TEST_PASSWORD", password)
    .output()
    .unwrap()
}

fn export(folder: &Path, pfx: &str, password: &str) -> Output {
    let path = folder.join(pfx);
    let path = path.to_str().unwrap();
    let password_name = "UPDATE_SIGNER_TEST_PASSWORD";
    signer(
        &[
            "export-public-key",
            "--pfx",
            path,
            "--password-env",
            password_name,
        ],
        password,
    )
}

#[test]
fn keys_and_signatures_are_those_of_dotnet() {
    let Some(folder) = folder() else {
        eprintln!("Skipped: DOTNET_CHECK_DIR has no keys.");
        return;
    };
    let output = export(&folder, "good.pfx", "throwaway");
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{error}");
    let key = fs::read_to_string(folder.join("public-key.txt")).unwrap();
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), key);

    for (pfx, password, expected) in [
        ("good.pfx", "wrong", "could not be loaded"),
        ("good.pfx", "", "password environment variable"),
        ("weak.pfx", "throwaway", "at least 2048 bits"),
        ("public-only.pfx", "throwaway", "RSA private key"),
        ("elliptic.pfx", "throwaway", "RSA private key"),
    ] {
        let output = export(&folder, pfx, password);
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && error.contains(expected),
            "{pfx}: {error}"
        );
        assert!(password.is_empty() || !error.contains(password));
    }

    let path = |name: &str| folder.join(name).to_str().unwrap().to_owned();
    fs::write(folder.join("Setup.exe"), "synthetic installer").unwrap();
    let output = signer(
        &[
            "sign",
            "--pfx",
            &path("good.pfx"),
            "--password-env",
            "UPDATE_SIGNER_TEST_PASSWORD",
            "--version",
            "9.8.7-rc.1",
            "--installer",
            &path("Setup.exe"),
            "--installer-url",
            "https://updates.example.test/r/Setup.exe?a=1&b=2",
            "--notes",
            NOTES,
            "--output",
            &path("manifest.json"),
        ],
        "throwaway",
    );
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{error}");
    let output = signer(
        &[
            "verify-installer",
            "--manifest",
            &path("manifest.json"),
            "--public-key",
            &key,
            "--installer",
            &path("Setup.exe"),
        ],
        "",
    );
    assert!(output.status.success());
}

/// The release script keeps the installer open for writing while it calls the tool.
#[test]
fn an_installer_that_is_open_for_writing_needs_permission() {
    use std::os::windows::fs::OpenOptionsExt;
    let folder = tempfile::tempdir().unwrap();
    let path = |name: &str| folder.path().join(name).to_str().unwrap().to_owned();
    let manifest = include_bytes!("fixtures/dotnet-manifest.json");
    fs::write(folder.path().join("manifest.json"), manifest).unwrap();
    fs::write(folder.path().join("Setup.exe"), "synthetic installer").unwrap();
    let _owner = fs::File::options()
        .read(true)
        .write(true)
        .share_mode(1)
        .open(folder.path().join("Setup.exe"))
        .unwrap();
    let (manifest, installer) = (path("manifest.json"), path("Setup.exe"));
    let mut arguments = vec![
        "verify-installer",
        "--manifest",
        &manifest,
        "--public-key",
        include_str!("fixtures/dotnet-public-key.txt"),
        "--installer",
        &installer,
    ];
    let output = signer(&arguments, "");
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("could not be accessed"), "{error}");
    arguments.extend(["--held-read-lock", "true"]);
    let output = signer(&arguments, "");
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{error}");
}
