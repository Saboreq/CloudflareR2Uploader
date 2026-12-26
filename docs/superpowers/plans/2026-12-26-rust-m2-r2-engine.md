# Milestone 2: R2 engine

**Goal:** Uploads, downloads, browsing, bulk actions, links and previews pass against a local fake R2 server.

- [x] `crates/fake-r2`: checks signatures, keeps objects in memory, causes slow transfers, errors, lost connections, lost answers, wrong ETags and lengths. Also a program (`fake-r2 --samples`), and its faults can be changed while it runs.
- [x] `crates/r2`: connection, error texts, retry, uploads with resume, queue, file list, details, plan and delete, copy and move, downloads, temporary links, previews.
- [x] Tests against the fake server for each behaviour the design says must not change.

Choices:

- The check after an upload is also repeated if it fails for a temporary reason. The .NET app gave up after one try.
- A delete removes exactly the objects that were counted for the question.
- A folder key is used exactly as listed. The .NET app normalised it, so deleting `a//` would also have taken in the rest of `a/`.
- Downloads write to a new `.r2partial` file and never open an existing one. A leftover from a crash is therefore not in the way.
- In a download, a file never takes the name of a folder from the same download.
- Images and PDFs are kept in memory for the preview, not in `PreviewCache`.
- XML and JSON are only re-indented; values stay exactly as stored.
- If the answer to the last step of a large upload is lost, the object counts only if its ETag follows from the uploaded parts.

Review: six findings fixed, each with a test. The most serious: a partial file could take the name of another object in the same download.
- "Cancel all" at the question about an existing object stops the whole queue, because that is what the button says. 1.x cancelled only that file. Parts that were uploaded are kept.
- Without the user's consent to overwrite, `PutObject` and `CompleteMultipartUpload` carry `If-None-Match: *`, which R2 supports for both. After a 412 the policy is applied again. A failed condition on `CompleteMultipartUpload` drops all parts on R2's side, so the engine looks once more right before it, and the parts survive in nearly every case.
- Known limit: moving and renaming inside the bucket checks the name first and then copies without a condition.
- An upload keeps its file open from the first check to the last, so that other programs cannot write to it on Windows. While it is paused it lets go of the file, because a pause can last for hours, and checks it again before it goes on.
