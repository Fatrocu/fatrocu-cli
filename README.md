# Fatrocu CLI

Inspect Turkish receipts and Z reports from a terminal. The CLI and [Fatrocu Desktop](https://github.com/Fatrocu/Fatrocu) share the same Rust core, local store and approval rules.

[Download 3.1.1](https://github.com/Fatrocu/fatrocu-cli/releases/tag/3.1.1) · [CLI guide](https://fatrocu.github.io/fatrocu-docs/cli/) · [Watch the 18-second demo](https://fatrocu.github.io/fatrocu-docs/cli/#demo) · [Release notes](docs/releases/3.1.1.md)

[![A synthetic receipt number read two ways, held for review](https://fatrocu.github.io/fatrocu-docs/media/cli.webp)](https://fatrocu.github.io/fatrocu-docs/cli/#demo)

## Invoices

`fatrocu-cli process --profile ID --ocr --auto invoice.xml bill.pdf` creates local drafts from UBL XML and PDF invoices. Review the first page of scans and verify totals and VAT. See the [3.1 guide](docs/releases/3.1.0.md).

## Assistant

Run a task on saved documents. Replace the IDs with explicitly selected taxpayers.

```sh
fatrocu-cli agent --profile ID1 --profile ID2 --month 2026-12 --allow-draft "Z raporlarını ve okunamayan fişleri kontrol et. Mesaj taslağı hazırla."
fatrocu-cli agent --profile ID1 --month 2026-12 --ledger ledger.csv --english "Check ledger and duplicates"
fatrocu-cli agent --profile ID1 --month 2026-12 --allow-preview "Prepare import preview"
```

Use "list documents" for the inventory. Results include the tool counts, document IDs and revisions, and relevant ledger line numbers. Protect the JSON like the original documents. Use one taxpayer per CSV. Use `--model-plan` to opt into the configured planner. Remote planning additionally requires `--allow-remote-prompt` each time.

Offline matching recognizes supported Turkish and English phrases. The selected profiles and month define scope. Check undated documents separately. Optional model planning sends the task text and permitted tool names to the configured endpoint. Keep sensitive details out of the prompt. The assistant cannot approve, export, post or send messages. Verify each suggestion.

## Inspect one image

Extract the unsigned x86_64 package for Windows or Linux and put the executable on PATH. Install Tesseract with Turkish data. Run this from a private folder outside Git.

```sh
fatrocu-cli ocr receipt.jpg
```

The JSON preview contains the recognized text, candidates, evidence lines, quality and second-pass status. No profile is required. In the [synthetic demo](https://fatrocu.github.io/fatrocu-docs/inbox/), the two engines read **44** and **4844**. Neither value is filled in automatically.

## Create a review draft

```sh
fatrocu-cli profile add --name Demo --tax-id 1234567890
# Replace PROFILE_ID with the returned id.
fatrocu-cli inbox --profile PROFILE_ID ./Inbox
fatrocu-cli process --ocr --kind receipt --profile PROFILE_ID ./Inbox/receipt-0001.png
```

Use `--kind z-report` for a daily closing report. Review the source and printed VAT breakdown before approving a record. See [local OCR setup](#local-ocr-drafts) for the optional second pass. The examples above do not use a model server.

## Mixed OKC batches

```sh
fatrocu-cli process --ocr --detect-okc --profile PROFILE_ID receipt.png closing.jpg
```

Each image or single-page PDF gets its own type. The supported types are receipt, Z report and fuel slip. An unclear type or poor image produces a per-file error. Successful drafts remain available even when the batch returns a nonzero exit code. Retry only the affected files with a better image or an explicit `--kind` instead of `--detect-okc`.

The OCR preview and stored OCR evidence can include `detected_kind` and a per-candidate `confidence` from 0 to 100. This is the original Tesseract token score or RapidOCR recognition score, rounded to an integer. Scores from different engines have different scales. Missing scores are omitted, including PDF text without OCR. Always check the printed value. A corrected value retains its original evidence.

Local OCR never calls a model endpoint. For a separate model-assisted import, choose the type explicitly, omit `--ocr`, and review the endpoint disclosure before authorizing any remote transfer.

## Build and test

```text
cargo build --locked
cargo test --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --check
```

PDF text extraction is implemented in Rust. PDF page previews and scanned-PDF inference also require Poppler `pdftoppm` on PATH. Optionally, `pdftotext` adds exact word coordinates. Install Poppler through your operating system package manager or a trusted distribution. Images use PNG/JPEG directly.

## Optional model-assisted workflow

Start an OpenAI-compatible model in your own runtime. Use its loopback URL and exact model ID. Existing settings are preserved. For example, replace MODEL_ID and the port below.

```sh
fatrocu-cli settings set --protocol open-ai-compatible --endpoint http://127.0.0.1:8080/v1 --model MODEL_ID --api-key-env ""
fatrocu-cli connection-check
```

The check queries `/models`. Model tasks use `/chat/completions`. Image inputs require vision support. Keep credentials in environment variables.

```text
fatrocu-cli profile add --name "Client legal name" --tax-id <VKN_OR_TCKN>
fatrocu-cli template list
fatrocu-cli process <file.xml> <scan.pdf> --profile <PROFILE_ID>
fatrocu-cli process <z-report.png> --profile <PROFILE_ID> --template okc --kind z-report
fatrocu-cli process <fuel-slip.jpg> --profile <PROFILE_ID> --template okc --kind utts
fatrocu-cli list
fatrocu-cli show <DOCUMENT_ID>
fatrocu-cli review <DOCUMENT_ID> --revision 1 --set seller_name="Correct legal name"
fatrocu-cli approve <DOCUMENT_ID> --revision 2
fatrocu-cli export --output <NEW_OUTPUT_PATH.xlsx> --format xlsx
fatrocu-cli reopen <DOCUMENT_ID> --revision 3
```

Use `--no-model` for deterministic/manual imports; unreadable fields remain null and require review. Nothing is auto-approved. Every edit/approval/reopen/delete requires the current revision, so an automation cannot overwrite a concurrent review. Approved records must be reopened before editing. `review --input` accepts the full Document returned by `show.document`; `--taxes` accepts a TaxRow array. `--set field=` clears a value.

Approval rejects missing required values until the reviewer corrects them or individually acknowledges the issue with `--acknowledge-missing <FIELD_PATH>`. Acknowledgement retains the null and needs-review flag; it does not invent a value. Invalid dates, tax IDs, decimals and coordinates cannot be acknowledged away.

For e-Archive, matching seller/buyer tax IDs determine sale/purchase. Neither or both matching leaves direction null. Z reports use Z number; UTTS additionally requires the plate. Original tax rows are retained. Merging groups only complete rows with the same tax type and exact rate.

## Settings, credentials and privacy

```text
fatrocu-cli settings show
fatrocu-cli settings set --default-export csv
fatrocu-cli settings set --endpoint <HTTPS_BASE_URL/v1> --model <MODEL_ID> --api-key-env MODEL_API_KEY
fatrocu-cli settings set --protocol anthropic --endpoint https://api.anthropic.com/v1 --model <MODEL_ID> --api-key-env ANTHROPIC_API_KEY
fatrocu-cli connection-check
fatrocu-cli backup <NEW_BACKUP_DIRECTORY>
fatrocu-cli restore <TRUSTED_BACKUP_DIRECTORY> <NEW_WORKSPACE_DIRECTORY>
```

Credentials are read from the named environment variable. They are never persisted in settings. OpenAI-compatible chat models must support text/image messages, JSON mode, temperature and max_tokens. Claude uses Messages protocol version 2023-06-01. Provider accounts, model availability and billing are managed by the user; live hosted-provider tests are not run without credentials and explicit data-transfer authorization.

For every non-loopback inference endpoint, the CLI prints the exact destination disclosure to stderr and refuses document transfer without `--allow-remote-document-transfer`. HTTP redirects and HTTP proxy use are disabled for model requests. No remote endpoint is configured by default. Connection checks do not send documents. Startup version checks use only release metadata and never alter JSON stdout.

The application-data directory is shared with the desktop. Override it with `FATROCU_DATA_DIR` or `--data-dir`. It contains SQLite records and retained originals, outside the installation. The core rejects data/backup/export destinations inside Git checkouts. Delete a document with `delete <ID> --revision <N>`; back up first if you need to retain it. Backup verifies the database and retained source checksums. Only referenced files are included. Restore a trusted local backup to a new directory, inspect it with `fatrocu-cli --data-dir NEW_WORKSPACE_DIRECTORY list`, then point the application to it. Settings come from the backup. In-flight jobs are excluded. Keep the original workspace until you have verified the restored data.

Telemetry preference defaults to enabled and can be changed with `settings set --telemetry false`. **Package collection and purge are deferred until the user decides its contents and disable/delete behavior.** No telemetry package is created, uploaded or erased by this implementation.

## Exports and custom templates

Only approved records can be exported. The saved default format is used when `--format` is omitted. XLSX has Documents and Taxes sheets; exact decimal text avoids numeric precision loss, and identifiers remain strings. CSV repeats document fields per tax row and neutralizes formula-like values. JSON includes the shared record schema. Outputs never overwrite an existing file.

`template add <DEFINITION.json>` saves a named custom template extending a built-in family. Definitions must retain built-in keys; see [schema and templates](docs/schema.md).

## Updates and extraction gate

`fatrocu-cli update` shows the latest published stable GitHub Release and its notes. `update --install` selects this OS/architecture, verifies its published SHA-256 digest and publisher identity, then installs with rollback. Windows requires the signed bundled helper and a confirmed certificate fingerprint in `FATROCU_TRUSTED_PUBLISHER_SHA256`; Linux requires minisign and a confirmed `FATROCU_TRUSTED_MINISIGN_KEY`. Missing trust information causes a refusal, never an unchecked install. See [release packaging](docs/releases.md).

Extraction benchmark: **NOT RUN (dataset pending)**. Do not enable it until the user explicitly confirms readiness and the workspace agent instructions are updated. See [private benchmark format](docs/benchmark.md) and the workspace `benchmarks.md`. Unit and integration tests use synthetic data and do not satisfy the private accuracy gate. No code PR may open until both template gates pass; no PR is merged by this work.

## Local Inbox
Run `fatrocu-cli inbox --profile PROFILE_ID /absolute/path/to/inbox` with an existing taxpayer and a local folder outside Git. The top level is scanned once. Symlinks and subfolders are skipped. Empty files, files over 64 MiB, failed image decoding and unreadable sources return issues. PDF and XML are fingerprinted without validating their contents.

The database remembers SHA-256 sightings per profile. A sighting says nothing about posting or approval. copy_of points to the first exact match in this folder. similar_to is a conservative thumbnail check for re-encoded images. It can miss alternate camera angles and mistake changes in tiny text for compression. Keep all sources for human review. JSON output contains local paths. Keep it private. No import, extraction, update check or model request runs for this command.

### Local text preview

Inbox shows advisory PNG/JPEG quality scores adapted from Capture. A score below 85 prompts inspection and never blocks import. The score measures image features only. A score of 100 can still accompany incorrect OCR. Full-page scans and photographed pages use different framing checks.

Run `fatrocu-cli ocr /path/to/receipt.jpg` or `fatrocu-cli ocr /path/to/document.pdf --page 2`. Select a regular file outside Git up to 64 MiB. The command returns JSON to stdout and skips profile storage, model calls and update checks. Keep the output private. It uses an existing PDF text layer first. Scanned PDFs need Poppler pdftoppm. Images and rendered pages need Tesseract with Turkish (tur) on PATH. Check with `tesseract --list-langs`. Pages start at 1, up to 50 per PDF. The OCR preview uses single-block segmentation (PSM 6). When both paper edges show a consistent tilt, it straightens a temporary copy and sets `deskewed`. The quality score still describes the original. Each unverified entry in `candidates` carries a literal value, a one-based line number and the source line in `text`. Conflicting values, lowercase IDs and amounts without Turkish thousands grouping above 999 are omitted from suggestions. Verify amounts and identifiers manually. No OCR text is posted, imported or approved.

## Local OCR drafts

For images, put Tesseract and Turkish language data on PATH. For single-page PDFs with no text layer install Poppler. Use a data folder and source files outside Git.

```text
fatrocu-cli inbox --profile <PROFILE_ID> <FOLDER>
fatrocu-cli process --ocr --kind receipt --profile <PROFILE_ID> <IMAGE>
fatrocu-cli process --ocr --kind z-report --profile <PROFILE_ID> <IMAGE>
fatrocu-cli show <DOCUMENT_ID>
```

This mode skips the endpoint and does not auto-approve. It keeps original files with the review record, checks exact duplicates per profile and marks suggestions for review. Use YYYY-MM-DD in saved dates. Aggregate VAT evidence does not create rate-specific rows. Compare the source before confirming amounts and entering the tax breakdown. OCR evidence stays in the review record and is stripped from exported JSON.

The optional second read uses an absolute `FATROCU_RAPID_DIR` containing `latin.onnx` and an isolated Python 3.12 runtime at `python/python.exe` on Windows or `python/bin/python` on Linux. Install `rapidocr-onnxruntime==1.4.4` in that runtime. Use [RapidAI Latin PP-OCRv3](https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv4/rec/latin_PP-OCRv3_rec_mobile.onnx) with SHA-256 `e9d7a33667e8aaa702862975186adf2012e3f390cc0f9422865957125f8071cf`. The Windows OCR pilot includes setup for both engines. No model download happens during OCR.

Inspect `second_pass` in the preview or `document.ocr` in a draft. A missing or failed helper leaves first-pass suggestions available. A region is eligible when a label is located and its value is absent or low-confidence. Valid second readings need a score of at least 0.97. Conflicting suggestions are withheld for review. Human verification is required even if both engines agree.

### Repeating the synthetic comparison

Use the sibling Sahtekar checkout with its requirements and fonts installed. Set the local rapid runtime as above, make the Turkish Tesseract executable available, and keep the OS temporary directory outside Git. Run the following from the CLI checkout.

```text
python scripts/benchmark-ocr.py target/release/fatrocu-cli --seed 42 --workers 2
```

This generates a temporary synthetic set, checks source hashes and compares the same CLI executable with and without the second engine. It counts exact field suggestions, conflicts, blank fields and elapsed time. It fails on a missing second pass, a drop in correct fields or an increase in errors. Worker counts affect elapsed time. The separate private extraction benchmark in docs/benchmark.md remains on hold.

For uneven lighting the first pass uses adaptive thresholding. A quality score below 85 leaves draft fields blank for manual entry, while the preview still shows any readings. A high image score never authorizes an export.

## Reconcile a month

```sh
fatrocu-cli reconcile --profile PROFILE_ID --month 2026-12 --ledger /path/outside/git/ledger.csv
```

Omit the ledger for local duplicate and Z sequence checks. Output includes source documents and a Turkish draft when there are missing documents or possible gaps. Keep it private. No record is changed, approved or sent.

Use UTF-8, comma or semicolon delimiters, **one row per document**, and one taxpayer per file. Column order is free. Headers are the names below or their Turkish equivalents in the example. A VAT-line export must first be grouped by document. This is a comparison format, not a direct import of the app's tax-row CSV.

```csv
taxpayer_id;date;document_type;seller_tax_id;document_number;gross_total;currency;device_serial
1234567890;2026-12-01;z_report;1234567890;0427;6786.24;TRY;DEMO000085
```

```csv
Mükellef VKN;Tarih;Belge Türü;Satıcı VKN;Belge No;Toplam;Para Birimi;Cihaz Sicili
1234567890;03.12.2026;e-Arşiv;2222222222;ABC2026000000042;1.500,00;TRY;
```

Kinds are receipt, z_report, utts and e_archive (Fiş, Z raporu, UTTS and e-Arşiv). Keep identifiers as text. Use 10/11 digit tax IDs, YYYY-MM-DD or DD.MM.YYYY dates, at most two decimals and a three-letter currency. Z reports require device_serial. Optional source_sha256 (SHA256) holds the full source hash. Maximum input size is 8 MiB. Invalid rows reject the entire file.

Comparison uses saved records in the selected month. Check undated documents and OCR values separately. Hash conflicts, multiple candidates and different currencies require review. Receipt numbers may repeat across registers. Sequence gaps refer only to observed Z reports on the same device within the month. Verify the serial, resets and unreadable numbers before requesting documents. Use review --set device_serial=DEMO000085 with the current revision to correct a Z device identifier.
