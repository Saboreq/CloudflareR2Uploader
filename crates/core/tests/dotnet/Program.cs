using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using CloudflareR2Uploader.Models;
using CloudflareR2Uploader.Services;
using CloudflareR2Uploader.Utilities;

// write <folder>             creates the fixtures the Rust tests read
// verify <folder>            reads the files a Rust test wrote
// protect <folder>           writes credentials.bin with DPAPI (Windows only)
// verify-protected <folder>  reads credentials.bin written by Rust (Windows only)
// signing-keys <folder>      creates throwaway certificates for the test of the signing tool
// verify-signed <folder>     checks the manifest that the Rust signing tool wrote there
string command = args[0];
string folder = Path.GetFullPath(args[1]);
Directory.CreateDirectory(folder);
string InFolder(string name) => Path.Combine(folder, name);

const string FirstProfile = "7f1c2b3a4d5e6f708192a3b4c5d6e7f8";
const string SecondProfile = "8e2d3c4b5a6f70819243b5c6d7e8f901";
DateTime moment = new DateTime(2026, 8, 4, 13, 15, 4, DateTimeKind.Utc).AddTicks(1234567);

Dictionary<string, R2Credentials> Credentials() => new Dictionary<string, R2Credentials>
{
    [FirstProfile] = new R2Credentials("made-up-id-1", "made-up-secret-zażółć"),
    [SecondProfile] = new R2Credentials("made-up-id-2", "made-up-secret-2"),
};

void Check(bool condition, string what)
{
    if (!condition) throw new InvalidOperationException("The .NET app disagrees about: " + what);
}

switch (command)
{
    case "write":
        WriteSettings();
        WriteUploadStates();
        WriteActivity();
        WriteCredentialLayouts();
        WriteManifest();
        break;
    case "verify":
        VerifySettings();
        VerifyUploadState();
        VerifyActivity();
        break;
    case "protect":
        Check(new CredentialProtectionService(null, InFolder("credentials.bin")).SaveProfiles(Credentials()), "protect");
        break;
    case "verify-protected":
        VerifyCredentials(new CredentialProtectionService(null, InFolder("credentials.bin")).LoadProfiles(null));
        break;
    case "signing-keys":
        WriteSigningKeys();
        break;
    case "verify-signed":
        VerifySigned();
        break;
    default:
        throw new ArgumentException(command);
}
return 0;

void WriteSettings()
{
    AppSettings settings = new AppSettings
    {
        KeyPrefix = "assets/ścieżka",
        MultipartThresholdMiB = 64, PartSizeMiB = 8, ParallelParts = 2, RetryAttempts = 7,
        RememberCredentials = true, PreserveFolderStructure = false, OverwriteBehavior = OverwriteBehavior.Rename,
        LogRetentionDays = 21, BrowserSortColumn = BrowserSortColumn.Size,
        BrowserSortDirection = BrowserSortDirection.Descending, DetailsPanelVisible = false, DetailsPanelWidth = 420,
        DetailsSelectedTab = 1, CloseToTray = false, MinimizeToTray = false, StartWithWindows = true, StartMinimized = true,
        ShowTrayNotifications = false, CheckForUpdatesAutomatically = false, SchemaVersion = 2, Theme = AppTheme.System,
        TemporaryLinkExpiryHours = 72, PreferPublicUrls = true, VerifyETagAfterUpload = false,
        ContinueTransfersWhileMinimized = false, ConfirmDeletes = false, ForgetCredentialsOnExit = true,
        ActivityRetentionDays = 90, NotifyOnTransferComplete = false, NotifyOnTransferFailure = false,
        NotifyOnConnectionError = false, NotifyOnUpdateAvailable = false, ActiveBucketProfileId = SecondProfile,
    };
    settings.BucketProfiles.Add(new R2BucketProfile { Id = FirstProfile, AccountId = "a1b2c3d4e5f60718293a4b5c6d7e8f90", BucketName = "storage", PublicBaseUrl = "https://cdn.example.com" });
    settings.BucketProfiles.Add(new R2BucketProfile { Id = SecondProfile, AccountId = "a1b2c3d4e5f60718293a4b5c6d7e8f90", BucketName = "gfnos", CustomEndpoint = "https://s3.example.com" });
    Check(new SettingsService(null, InFolder("settings-v2.json")).Save(settings), "settings");
}

void WriteUploadStates()
{
    // Letters whose upper case differs between languages and libraries.
    string[] paths =
    {
        @"C:\data\source.bin", @"C:\Users\Zażółć\Gęślą jaźń.zip", @"D:\ızgara\İstanbul.txt", @"C:\Straße\ŉ ǰ ΐ.txt",
        @"C:\ᾳῃῳ ᾀᾗᾧ.txt", @"C:\отчёт-2026.pdf", @"C:\ǆ ǅ ǆ ﬁ.txt", "\\\\server\\share\\レポート😀.xlsx", @"C:\ſ ƛ ɤ K Å.bin",
    };
    // From 248 characters on, the queue uses the extended form.
    string[] longPaths =
    {
        @"C:\" + new string('a', 244), @"C:\" + new string('a', 245), @"\\server\share\" + new string('ż', 300),
        @"C:\" + string.Concat(Enumerable.Repeat("😀", 123)),
    };
    File.WriteAllLines(InFolder("state-ids.txt"), paths.Concat(longPaths).Select(path =>
        path + "|" + UploadStateStore.BuildStateId(PathUtility.ToExtendedLengthPath(path), "storage", "assets/Źródło.bin")));

    MultipartUploadState state = new MultipartUploadState
    {
        LocalFilePath = paths[1], FileSize = 20_000_000, BucketName = "storage", ObjectKey = "assets/Źródło.bin",
        UploadId = "upload/id+1==", PartSize = 8 * MultipartCalculator.MiB, ContentType = "application/zip",
        LastWriteUtc = moment, CreatedUtc = moment.AddMinutes(5),
    };
    state.SetPart(new CompletedPartState(2, "\"etag-2\"", 8 * MultipartCalculator.MiB));
    state.SetPart(new CompletedPartState(1, "\"etag-1\"", 8 * MultipartCalculator.MiB));
    Check(new UploadStateStore(null, InFolder("state")).Save(state), "upload state");
}

List<ActivityRecord> Records()
{
    List<ActivityRecord> records = new List<ActivityRecord>();
    foreach (ActivityAction action in Enum.GetValues<ActivityAction>())
    {
        records.Add(new ActivityRecord
        {
            Id = "record-" + (int)action, TimestampUtc = moment.AddMinutes((int)action), Action = action,
            Result = (ActivityResult)((int)action % 6), Target = "assets/żółw \"" + action + "\".bin", SecondaryTarget = "",
            BucketName = "storage", ProfileId = FirstProfile, SizeBytes = action == ActivityAction.Upload ? 5_000_000_000 : null,
            DurationMilliseconds = action == ActivityAction.Download ? 420 : null, ErrorCode = "SlowDown",
            ErrorMessage = "=line, one", CorrelationId = "c",
        });
    }
    return records;
}

void WriteActivity()
{
    File.Delete(InFolder("activity.jsonl"));
    using ActivityHistoryService history = new ActivityHistoryService(null, InFolder("activity.jsonl"));
    foreach (ActivityRecord record in Records()) history.RecordAsync(record).GetAwaiter().GetResult();
    File.WriteAllText(InFolder("activity.csv"), ActivityCsvExporter.Export(Records()));
}

void WriteCredentialLayouts()
{
    byte[] Encode(string method, object value) => (byte[])typeof(CredentialProtectionService)
        .GetMethod(method, BindingFlags.NonPublic | BindingFlags.Static)!.Invoke(null, new[] { value })!;
    File.WriteAllBytes(InFolder("credentials-profiles.plain"), Encode("EncodeProfiles", Credentials()));
    File.WriteAllBytes(InFolder("credentials-single.plain"), Encode("EncodeLegacy", Credentials()[FirstProfile]));
}

void WriteManifest()
{
    using RSA key = RSA.Create(3072);
    UpdateManifest manifest = new UpdateManifest
    {
        SchemaVersion = 1, Version = "2.0.0-rc.1", InstallerUrl = "https://updates.example.com/r2/setup.exe",
        Sha256 = Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes("setup"))).ToLowerInvariant(), SizeBytes = 5,
        PublishedUtc = new DateTimeOffset(moment), Notes = string.Concat(Enumerable.Repeat("Zmiany 😀\n", 30)),
    };
    UpdateManifestSignature.Sign(manifest, key);
    File.WriteAllBytes(InFolder("manifest.json"), System.Text.Json.JsonSerializer.SerializeToUtf8Bytes(manifest));
    File.WriteAllText(InFolder("manifest-public-key.txt"), Convert.ToBase64String(key.ExportSubjectPublicKeyInfo()));
    File.WriteAllBytes(InFolder("manifest.payload"), (byte[])typeof(UpdateManifestSignature)
        .GetMethod("CreatePayload", BindingFlags.NonPublic | BindingFlags.Static)!.Invoke(null, new object[] { manifest })!);
}

void VerifySettings()
{
    AppSettings settings = new SettingsService(null, InFolder("settings.json")).Load();
    Check(File.Exists(InFolder("settings.json")), "settings are readable");
    Check(settings.BucketProfiles.Count == 2 && settings.BucketName == "gfnos", "bucket profiles");
    Check(settings.KeyPrefix == "assets/ścieżka" && settings.PartSizeMiB == 8 && settings.RetryAttempts == 7, "transfer settings");
    Check(settings.Theme == AppTheme.System && !settings.VerifyETagAfterUpload && settings.ForgetCredentialsOnExit, "version 2 settings");
    Check(settings.OverwriteBehavior == OverwriteBehavior.Rename && settings.SchemaVersion == 2, "overwrite and schema");
}

void VerifyUploadState()
{
    UploadStateStore store = new UploadStateStore(null, InFolder("state"));
    MultipartUploadState state = store.LoadAll().Single();
    Check(state.StateId == UploadStateStore.BuildStateId(state.LocalFilePath, state.BucketName, state.ObjectKey), "state id");
    Check(store.Load(state.StateId) != null, "state file name");
    Check(state.LastWriteUtc == moment && state.UploadId == "upload/id+1==", "state fields");
    Check(state.Parts.Count == 2 && state.Parts[0].ETag == "\"etag-1\"", "state parts");
}

void VerifyActivity()
{
    using ActivityHistoryService history = new ActivityHistoryService(null, InFolder("activity.jsonl"));
    IReadOnlyList<ActivityRecord> read = history.QueryAsync(new ActivityQuery()).GetAwaiter().GetResult();
    List<ActivityRecord> expected = Records();
    Check(read.Count == expected.Count, "activity count");
    foreach (ActivityRecord record in read)
    {
        ActivityRecord original = expected.Single(e => e.Id == record.Id);
        Check(record.Target == original.Target && record.TimestampUtc == original.TimestampUtc && record.Action == original.Action
            && record.Result == original.Result && record.SizeBytes == original.SizeBytes
            && record.DurationMilliseconds == original.DurationMilliseconds, "activity " + record.Id);
    }
}

void VerifyCredentials(Dictionary<string, R2Credentials> read)
{
    Dictionary<string, R2Credentials> expected = Credentials();
    Check(read.Count == expected.Count, "credential count");
    foreach (KeyValuePair<string, R2Credentials> entry in expected)
        Check(read[entry.Key].SecretAccessKey == entry.Value.SecretAccessKey && read[entry.Key].AccessKeyId == entry.Value.AccessKeyId, "credentials");
}

void WriteSigningKeys()
{
    // Protects nothing: the keys exist only as long as the test.
    const string Password = "throwaway";
    void Save(string name, CertificateRequest request, bool withKey = true)
    {
        using X509Certificate2 certificate = request.CreateSelfSigned(DateTimeOffset.UtcNow.AddMinutes(-1), DateTimeOffset.UtcNow.AddDays(1));
        using X509Certificate2 publicOnly = X509CertificateLoader.LoadCertificate(certificate.Export(X509ContentType.Cert));
        File.WriteAllBytes(InFolder(name), (withKey ? certificate : publicOnly).Export(X509ContentType.Pkcs12, Password));
    }
    CertificateRequest Rsa(RSA key) => new CertificateRequest("CN=Test", key, HashAlgorithmName.SHA256, RSASignaturePadding.Pkcs1);
    using RSA good = RSA.Create(3072);
    using RSA weak = RSA.Create(1024);
    using ECDsa other = ECDsa.Create(ECCurve.NamedCurves.nistP256);
    Save("good.pfx", Rsa(good));
    Save("weak.pfx", Rsa(weak));
    Save("public-only.pfx", Rsa(good), withKey: false);
    Save("elliptic.pfx", new CertificateRequest("CN=Test", other, HashAlgorithmName.SHA256));
    File.WriteAllText(InFolder("public-key.txt"), Convert.ToBase64String(good.ExportSubjectPublicKeyInfo()));
}

void VerifySigned()
{
    byte[] json = File.ReadAllBytes(InFolder("manifest.json"));
    UpdateManifest manifest = UpdateManifestJson.DeserializeManifest(json);
    Check(UpdateManifestSignature.Verify(manifest, File.ReadAllText(InFolder("public-key.txt"))), "signature");
    Check(manifest.Version == "9.8.7-rc.1" && manifest.Notes == "Zażółć — 安全 ✅ \"<&>\"", "manifest fields");
    string again = System.Text.Json.JsonSerializer.Serialize(manifest, new System.Text.Json.JsonSerializerOptions { WriteIndented = true, NewLine = "\r\n" });
    Check(again == Encoding.UTF8.GetString(json), "the bytes of the manifest");
}
