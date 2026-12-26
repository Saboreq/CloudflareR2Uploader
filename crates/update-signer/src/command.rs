//! The commands and what they check.

use std::{collections::HashMap, fmt, io, path::Path};

use uploader_core::{
    manifest::{self, MAX_INSTALLER_BYTES, Manifest},
    time,
    version::SemanticVersion,
};
use uploader_platform::signature;
use zeroize::Zeroizing;

use crate::{files, json, system};

const MAX_MANIFEST: u64 = 64 * 1024;
const MAX_CERTIFICATE: u64 = 1024 * 1024;
const MAX_VERSION: usize = 128;

const USAGE: &str = "Usage:
  export-public-key --pfx PATH --password-env NAME
  sign --pfx PATH --password-env NAME --version VERSION --installer PATH --installer-url HTTPS_URL [--notes TEXT] --output PATH [--held-read-lock true]
  validate-public-key --public-key BASE64_SUBJECT_PUBLIC_KEY_INFO
  validate-installer-metadata --installer PATH --version VERSION
  verify --manifest PATH --public-key BASE64_SUBJECT_PUBLIC_KEY_INFO
  verify-installer --manifest PATH --public-key BASE64_SUBJECT_PUBLIC_KEY_INFO --installer PATH [--held-read-lock true]";

/// Never contains a password or other secrets.
#[derive(Debug)]
pub enum Error {
    Text(&'static str),
    File,
    Json,
    Cryptography,
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn text(text: &'static str) -> Self {
        Self::Text(text)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Text(text) => text,
            Self::File => "The requested input or output file could not be accessed.",
            Self::Json => "The update manifest is not valid JSON.",
            Self::Cryptography => "The signing operation could not be completed.",
        })
    }
}

impl From<io::Error> for Error {
    fn from(_: io::Error) -> Self {
        Self::File
    }
}

/// Returns what to print.
pub fn run(arguments: &[String]) -> Result<String> {
    let usage = Error::Text(USAGE);
    let Some((command, rest)) = arguments.split_first() else {
        return Err(usage);
    };
    match command.as_str() {
        "export-public-key" => {
            let options = Options::parse(rest, &["--pfx", "--password-env"], &[])?;
            load_key(&options)?.public_key()
        }
        "sign" => sign(&Options::parse(
            rest,
            &[
                "--pfx",
                "--password-env",
                "--version",
                "--installer",
                "--installer-url",
                "--output",
            ],
            &["--notes", "--held-read-lock"],
        )?),
        "validate-public-key" => {
            let options = Options::parse(rest, &["--public-key"], &[])?;
            if !signature::is_valid_public_key(options.get("--public-key")?) {
                return Err(Error::Text(
                    "The update public key is not a canonical RSA SubjectPublicKeyInfo of at least 2048 bits.",
                ));
            }
            Ok("Update public key verified.".to_owned())
        }
        "validate-installer-metadata" => {
            validate_metadata(&Options::parse(rest, &["--installer", "--version"], &[])?)
        }
        "verify" => {
            let options = Options::parse(rest, &["--manifest", "--public-key"], &[])?;
            verified_manifest(&options)?;
            Ok("Update manifest signature verified.".to_owned())
        }
        "verify-installer" => verify_installer(&Options::parse(
            rest,
            &["--manifest", "--public-key", "--installer"],
            &["--held-read-lock"],
        )?),
        _ => Err(usage),
    }
}

struct Options<'a>(HashMap<&'a str, &'a str>);

impl<'a> Options<'a> {
    fn parse(arguments: &'a [String], required: &[&str], optional: &[&str]) -> Result<Self> {
        let usage = || Error::Text(USAGE);
        let mut values = HashMap::new();
        for pair in arguments.chunks(2) {
            let [name, value] = pair else {
                return Err(usage());
            };
            let is_known = required.contains(&name.as_str()) || optional.contains(&name.as_str());
            if !is_known || values.insert(name.as_str(), value.as_str()).is_some() {
                return Err(usage());
            }
        }
        let is_complete = required.iter().all(|name| values.contains_key(name));
        let held = values.get("--held-read-lock");
        if !is_complete || held.is_some_and(|value| *value != "true") {
            return Err(usage());
        }
        Ok(Self(values))
    }

    fn get(&self, name: &str) -> Result<&'a str> {
        let value = self.0.get(name).filter(|value| !value.trim().is_empty());
        value
            .copied()
            .ok_or(Error::Text("A required command value is missing."))
    }

    fn path(&self, name: &str) -> Result<&'a Path> {
        self.get(name).map(Path::new)
    }

    /// The release script holds the installer open itself.
    fn is_held(&self) -> bool {
        self.0.contains_key("--held-read-lock")
    }
}

fn load_key(options: &Options) -> Result<system::PrivateKey> {
    let password = std::env::var(options.get("--password-env")?)
        .ok()
        .filter(|password| !password.is_empty())
        .map(Zeroizing::new)
        .ok_or(Error::Text(
            "The named password environment variable is missing or empty.",
        ))?;
    let pfx =
        files::read(options.path("--pfx")?, MAX_CERTIFICATE).map_err(|error| match error {
            Error::File => Error::File,
            _ => Error::Text("The password-protected signing certificate could not be loaded."),
        })?;
    system::PrivateKey::load(&pfx, &password)
}

fn sign(options: &Options) -> Result<String> {
    let invalid = || Error::Text("The update manifest fields are invalid.");
    let version = options.get("--version")?;
    if !manifest::is_valid_version(version) {
        return Err(invalid());
    }
    let installer = options.path("--installer")?;
    let certificate = options.path("--pfx")?;
    let output = std::path::absolute(options.path("--output")?)?;
    if files::is_same(&output, installer) || files::is_same(&output, certificate) {
        return Err(Error::Text(
            "The manifest output must be different from the installer and signing certificate.",
        ));
    }
    if !installer.is_file() {
        return Err(Error::Text("The installer file could not be found."));
    }
    let file = files::open(installer, options.is_held())?;
    let size = i64::try_from(file.metadata()?.len()).unwrap_or(i64::MAX);
    if !(1..=MAX_INSTALLER_BYTES).contains(&size) {
        return Err(Error::Text(
            "The installer size is outside the supported range.",
        ));
    }
    let mut manifest = Manifest {
        schema_version: 1,
        version: version.to_owned(),
        installer_url: options.get("--installer-url")?.to_owned(),
        sha256: files::sha256(file)?,
        size_bytes: size,
        published_utc: time::now(),
        notes: (*options.0.get("--notes").unwrap_or(&"")).to_owned(),
        signature_algorithm: manifest::ALGORITHM.to_owned(),
        signature: String::new(),
    };
    let key = load_key(options)?;
    let payload = manifest.payload().map_err(|_| invalid())?;
    manifest.signature = manifest::encode_base64(&key.sign(&payload)?);
    // Clients refuse whatever they cannot verify, so a bad file must never be written.
    if !signature::verify(&manifest, &key.public_key()?) {
        return Err(Error::Cryptography);
    }
    files::replace(&output, &json::write(&manifest))?;
    Ok("Signed update manifest.".to_owned())
}

fn verified_manifest(options: &Options) -> Result<Manifest> {
    let json = files::read(options.path("--manifest")?, MAX_MANIFEST)?;
    let manifest = Manifest::parse(&json).map_err(|_| Error::Json)?;
    if !signature::verify(&manifest, options.get("--public-key")?) {
        return Err(Error::Text(
            "The update manifest signature verification failed.",
        ));
    }
    Ok(manifest)
}

fn verify_installer(options: &Options) -> Result<String> {
    let manifest = verified_manifest(options)?;
    let mismatch = || Error::Text("The published installer does not match the signed manifest.");
    let path = options.path("--installer")?;
    if !path.is_file() {
        return Err(mismatch());
    }
    let file = files::open(path, options.is_held())?;
    if file.metadata()?.len() != manifest.size_bytes as u64
        || files::sha256(file)? != manifest.sha256
    {
        return Err(mismatch());
    }
    Ok("Published installer verified against the signed manifest.".to_owned())
}

fn validate_metadata(options: &Options) -> Result<String> {
    let path = options.path("--installer")?;
    let is_exe = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"));
    let size = path.metadata().map_or(0, |metadata| metadata.len());
    if !is_exe || !path.is_file() || !(1..=MAX_INSTALLER_BYTES as u64).contains(&size) {
        return Err(Error::Text(
            "The release installer is not a supported EXE file.",
        ));
    }
    let version = options.get("--version")?;
    let version = SemanticVersion::parse(version)
        .filter(|_| version.len() <= MAX_VERSION)
        .ok_or(Error::Text(
            "The requested installer version is not a valid Semantic Version.",
        ))?;
    let [major, minor, patch] = version.file_version().ok_or(Error::Text(
        "The requested installer version cannot be represented by Windows file-version metadata.",
    ))?;
    let is_expected = system::file_version(path).is_some_and(|found| {
        // Inno Setup fills up texts with spaces.
        found.product_name.trim_end() == "Cloudflare R2 Uploader"
            && found.description.trim_end() == "Cloudflare R2 Uploader Setup"
            && found.numbers == [major, minor, patch, 0]
    });
    if !is_expected {
        return Err(Error::Text(
            "The release installer does not contain the expected product and version metadata.",
        ));
    }
    Ok("Release installer metadata verified.".to_owned())
}

#[cfg(test)]
mod tests {
    use std::{fs, path::PathBuf};

    /// From the .NET tool: a manifest, its public key, and the installer it describes.
    const MANIFEST: &str = include_str!("../tests/fixtures/dotnet-manifest.json");
    const KEY: &str = include_str!("../tests/fixtures/dotnet-public-key.txt");
    const INSTALLER: &str = "synthetic installer";

    struct Files {
        folder: tempfile::TempDir,
    }

    impl Files {
        fn new() -> Self {
            let folder = tempfile::tempdir().unwrap();
            fs::write(folder.path().join("manifest.json"), MANIFEST).unwrap();
            fs::write(folder.path().join("Setup.exe"), INSTALLER).unwrap();
            Self { folder }
        }

        fn path(&self, name: &str) -> String {
            self.folder.path().join(name).to_string_lossy().into_owned()
        }
    }

    fn run(arguments: &[&str]) -> std::result::Result<String, String> {
        let arguments: Vec<String> = arguments.iter().map(|text| (*text).to_owned()).collect();
        super::run(&arguments).map_err(|error| error.to_string())
    }

    fn fails(arguments: &[&str], part: &str) {
        let error = run(arguments).unwrap_err();
        assert!(error.contains(part), "{error}");
    }

    #[test]
    fn a_manifest_from_dotnet_is_accepted_and_changes_are_not() {
        let files = Files::new();
        let manifest = files.path("manifest.json");
        let verify = ["verify", "--manifest", &manifest, "--public-key", KEY];
        assert_eq!(run(&verify).unwrap(), "Update manifest signature verified.");
        fs::write(&manifest, MANIFEST.replace("\"9.8.7", "\"9.8.8")).unwrap();
        fails(&verify, "verification failed");
        fs::write(&manifest, format!("{MANIFEST}{{}}")).unwrap();
        fails(&verify, "not valid JSON");
        fs::write(&manifest, "").unwrap();
        fails(&verify, "size");
        fs::write(&manifest, " ".repeat(65 * 1024)).unwrap();
        fails(&verify, "size");
        fs::remove_file(&manifest).unwrap();
        fails(&verify, "could not be accessed");
    }

    #[test]
    fn the_installer_must_match_the_manifest() {
        let files = Files::new();
        let (manifest, installer) = (files.path("manifest.json"), files.path("Setup.exe"));
        let verify = [
            "verify-installer",
            "--manifest",
            &manifest,
            "--public-key",
            KEY,
            "--installer",
            &installer,
            "--held-read-lock",
            "true",
        ];
        assert!(run(&verify).is_ok());
        assert!(run(&verify[..7]).is_ok());
        fs::write(&installer, "different_installer").unwrap();
        fails(&verify, "does not match");
        fs::remove_file(&installer).unwrap();
        fails(&verify, "does not match");
    }

    #[test]
    fn public_keys_are_checked() {
        assert!(run(&["validate-public-key", "--public-key", KEY]).is_ok());
        for key in ["not base64", "MAA=", &format!("{KEY}\n")] {
            fails(&["validate-public-key", "--public-key", key], "canonical");
        }
        fails(&["validate-public-key", "--public-key", " "], "missing");
    }

    #[test]
    fn a_wrong_command_line_shows_the_usage() {
        for arguments in [
            &[][..],
            &["help"],
            &["verify"],
            &["verify", "--manifest"],
            &["verify", "--manifest", "a"],
            &["verify", "--manifest", "a", "--public-key", "b", "--x", "c"],
            &[
                "validate-public-key",
                "--public-key",
                "a",
                "--public-key",
                "a",
            ],
            &[
                "verify-installer",
                "--manifest",
                "a",
                "--public-key",
                "b",
                "--installer",
                "c",
                "--held-read-lock",
                "yes",
            ],
        ] {
            fails(arguments, "Usage:\n  export-public-key --pfx PATH");
        }
    }

    fn sign<'a>(pfx: &'a str, installer: &'a str, output: &'a str) -> Vec<&'a str> {
        vec![
            "sign",
            "--pfx",
            pfx,
            "--password-env",
            "UPDATE_SIGNER_TEST_NO_PASSWORD",
            "--version",
            "2.0.0",
            "--installer",
            installer,
            "--installer-url",
            "https://updates.example.test/Setup.exe",
            "--output",
            output,
        ]
    }

    #[test]
    fn signing_never_replaces_its_own_input() {
        let files = Files::new();
        let installer = files.path("Setup.exe");
        let pfx = files.path("key.pfx");
        fs::write(&pfx, "key").unwrap();
        let indirect = files.path("x/../Setup.exe");
        fs::create_dir(files.path("x")).unwrap();
        for output in [&installer, &pfx, &indirect] {
            fails(&sign(&pfx, &installer, output), "must be different");
        }
        if cfg!(windows) {
            let other_case = files.path("SETUP.EXE");
            fails(&sign(&pfx, &installer, &other_case), "must be different");
        }
        assert_eq!(fs::read_to_string(&installer).unwrap(), INSTALLER);
        assert_eq!(fs::read_to_string(&pfx).unwrap(), "key");
    }

    #[test]
    fn signing_checks_its_input_before_it_reads_the_key() {
        let files = Files::new();
        let (installer, output) = (files.path("Setup.exe"), files.path("new.json"));
        let mut arguments = sign("missing.pfx", &installer, &output);
        fails(&arguments, "password environment variable");
        let long = format!("2.0.0-{}", "a".repeat(123));
        for version in ["2.0", "2.0.0+build", &long] {
            arguments[6] = version;
            fails(&arguments, "fields are invalid");
        }
        arguments[6] = "2.0.0";
        fs::write(&installer, "").unwrap();
        fails(&arguments, "size");
        fs::remove_file(&installer).unwrap();
        fails(&arguments, "could not be found");
        assert!(!PathBuf::from(output).exists());
    }

    #[test]
    fn installer_versions_are_checked_before_the_file() {
        let files = Files::new();
        let installer = files.path("Setup.exe");
        let check = |version: &str, part: &str| {
            let arguments = [
                "validate-installer-metadata",
                "--installer",
                &installer,
                "--version",
                version,
            ];
            fails(&arguments, part);
        };
        for version in ["1.0.0-", "1.0.0-01", " 1.0.0", "1.0.0\n", "1.0.0+a..1"] {
            check(version, "not a valid Semantic Version");
        }
        check(
            &format!("1.0.0-{}", "a".repeat(123)),
            "not a valid Semantic Version",
        );
        check("65536.0.0", "cannot be represented");
        // This file has no version data at all.
        check("65535.65535.65535", "does not contain the expected");
        check("1.0.0-rc.1+build.0007", "does not contain the expected");
        let text = files.path("manifest.json");
        fails(
            &[
                "validate-installer-metadata",
                "--installer",
                &text,
                "--version",
                "1.0.0",
            ],
            "not a supported EXE",
        );
    }
}
