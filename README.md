<p align="center"><img src="docs/images/banner.svg" width="100%" alt="Rusty Receipts: Reconcile purchases, refunds and return deadlines"></p>
<h1 align="center"><img src="docs/images/icon.svg" width="40" height="40" align="middle" alt=""> Rusty Receipts</h1>
<p align="center">
  <a href="https://github.com/rusty-win-tools/Receipts/actions/workflows/windows.yml"><img src="https://github.com/rusty-win-tools/Receipts/actions/workflows/windows.yml/badge.svg?branch=main" alt="Windows CI and release"></a>
  <a href="https://github.com/rusty-win-tools/Receipts/actions/workflows/security.yml"><img src="https://github.com/rusty-win-tools/Receipts/actions/workflows/security.yml/badge.svg?branch=main" alt="Repository security"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
</p>
<p align="center"><a href="#windows-downloads">Install</a> &middot; <a href="#add-a-receipt">Add a receipt</a> &middot; <a href="#local-data-and-shortcuts">Shortcuts</a> &middot; <a href="#build-and-test">Build</a> &middot; <a href="https://github.com/rusty-win-tools/Receipts/blob/main/docs/images/icon.ico?raw=true">Windows icon</a></p>

Keep a local register of purchases, compare receipts with statement debits, and track return, warranty and refund deadlines.

## Windows downloads

Choose the download that matches **Settings > System > About > System type**. No GitHub account is required.

| Your PC | Installer | Portable |
| --- | --- | --- |
| Intel or AMD (x64) | [Install x64](https://github.com/rusty-win-tools/Receipts/releases/latest/download/Receipts-windows-x64.msi) | [x64 ZIP](https://github.com/rusty-win-tools/Receipts/releases/latest/download/Receipts-windows-x64.zip) |
| Windows on Arm (ARM64) | [Install ARM64](https://github.com/rusty-win-tools/Receipts/releases/latest/download/Receipts-windows-arm64.msi) | [ARM64 ZIP](https://github.com/rusty-win-tools/Receipts/releases/latest/download/Receipts-windows-arm64.zip) |

- **Installer:** Close the app before updating. Run the MSI, then open **Rusty Receipts** from Start. It installs for your account only. Uninstall in **Settings > Apps** without removing your data or portable copies.
- **Portable:** Extract the **entire ZIP** into a new folder and run `Receipts.exe`. Keep `rusty-receipts-engine.exe`, the runtime, resources and subfolders together.

Both formats contain the WinUI 3 app, its local Rust engine, .NET and the Windows App SDK.
`Receipts.exe` alone is not a portable copy. To check the download in PowerShell, run
`Get-FileHash .\Receipts-windows-x64.msi -Algorithm SHA256`, replacing the filename with your MSI or ZIP.
Compare the hash with the entry in [SHA256SUMS.txt](https://github.com/rusty-win-tools/Receipts/releases/latest/download/SHA256SUMS.txt) from the same release.

No bank connection or online account is needed.

## Add a receipt

- Choose **New receipt** or press **Ctrl+N**. Enter a vendor, purchase date (`YYYY-MM-DD`), positive total with a decimal point, and three-letter currency code. Notes, deadlines and a file are optional. Save using **Ctrl+S** or **Save receipt**.
- Drop a photo or PDF on the window, or use **Attach photo or PDF** in the editor. Dropping a receipt while editing attaches it to the open draft. Only a reference is stored. Keep the original in place. If it moves, edit the receipt and choose **Change**. **Show in folder** selects the file in Explorer. Detaching or deleting a receipt never deletes its file.
- **Read text offline** uses the Windows OCR engine with installed profile languages. It reads the first page of an unlocked PDF or one image (JPG/JPEG, PNG, BMP, TIF/TIFF, WebP or HEIC where Windows has the codec). Maximum OCR input: 32 MiB. Review the text, copy selected details, or use the first line as an empty vendor. OCR does not silently set amounts or dates. The preview itself is not saved.
- If OCR is unavailable, check Windows language options for installed OCR support. Try a clear upright JPG/PNG or enter the details manually. No recognition service or automatic download is used.
- **Statements → Create receipt** pre-fills a draft from a debit. Review it, save it, then confirm the link. Matching entries or files trigger a possible-duplicate prompt; separate purchases can still be recorded.

## Import and reconcile

1. Drop a CSV/TSV, press **Ctrl+O**, or choose **Import CSV**. Use a local UTF-8 file with a header, comma/semicolon/tab delimiters, and standard double-quoted fields. Embedded commas, line breaks, doubled quotes and a UTF-8 BOM are supported. Limit: 16 MiB, 100,000 data rows and 3–64 columns.
2. Check the first-row samples and map date, merchant and amount. Choose date order (four-digit year, `-`, `/` or `.` separators), decimal mark and sign convention. With separate debit and credit columns, the column determines direction regardless of sign; at most one side may be nonzero. Choose a currency column or supply one code **only** for a single-currency statement.
3. **Check & preview** rejects the whole batch if a row is invalid. Correct the mapping or fix a copy of the CSV. Verify that purchases are negative and credits positive, then choose **Import**. Only mapped transaction fields are retained.
4. Select a receipt to open **Review → Purchase debit**. Suggested debits have the same currency and exact total within seven days either side of purchase. Vendor words and posting-date proximity determine ranking. Multiple possibilities, including two receipts competing for a single debit, are marked **Ambiguous**. Select a row and check the confirmation. No transaction is ever linked automatically.
5. Use **Manual** to see unused debits in the same currency even if the posted amount or date differs. The receipt total is preserved; a different debit amount stays flagged. **Unlink** releases a mistaken choice. **Edit receipt** changes the saved fields, preserving existing links. Unlink first if a correction would invalidate them, such as changing currency.

Example **synthetic** statement:

```csv
Date,Description,Amount,Currency
2024-03-01,"Example, Supply",-12.50,USD
2024-03-15,"Example, Supply",2.00,USD
2024-03-16,"Example, Supply",3.01,USD
```

Amounts use exact integer minor units, with currency-specific precision (for example USD 2, JPY 0, KWD 3, CLF 4); extra digits are rejected, not rounded. Three-letter codes default to two decimals unless listed as an exception in `src\statement.rs`. There is no conversion between currencies. Thousands groups require three digits. Parentheses indicate a negative amount.

Duplicate identity is date, case-insensitive whitespace-normalized merchant, signed amount and currency. Previously imported rows, repeat rows in the file and zero amounts are counted separately. If genuinely identical charges should remain separate, enable **Keep identical rows**; existing occurrences are then subtracted one-for-one. Different accounts cannot be distinguished automatically. To undo a bad mapping, unlink any matching rows, select a transaction in **Statements**, confirm **Remove import**, then reimport. This removes that batch only, not the source CSV or receipts.

## Deadlines and credits

Enter the actual return and warranty end dates. **Deadlines** uses the local calendar, includes the final day, and distinguishes active dates, the next 30 days, overdue refunds and history. Marking **Already returned** closes the return reminder, not the warranty or refund. These are in-app reminders, not background notifications.

To track a refund, enter both the expected amount (up to the receipt total) and due date. Open **Review → Refund credits**. Eligible credits must be in the same currency, dated on or after purchase, unclaimed and no larger than the outstanding balance. Suggestions are within 30 days either side of the due date; partial credits also need a related vendor. **Manual** lists other eligible credits. Explicitly apply each credit. The outstanding amount decreases until fully received; overdue balances remain active. Unlinking a credit restores that amount. One transaction cannot be shared across receipts. No claim, dispute, return or refund is sent to anyone.

## Local data and shortcuts

- **Export register** writes all receipts, notes, match details, deadline statuses, credits and outstanding balances to a new CSV. It does not export file paths or OCR previews. Formula-like text is prefixed with an apostrophe. Treat exports as private.
- Data lives in `%LOCALAPPDATA%\Rusty\Receipts.WinUI\receipts.json` as plain local JSON, including the reference paths. Appearance is saved separately. Back up the JSON **and the original files** with Receipts closed. A failed load blocks changes rather than overwriting data. The app does not transmit or log receipt or statement contents.
- **Ctrl+F** focuses a visible search filter; **Ctrl+B** toggles the sidebar. The sidebar also switches light/dark mode.

## App updates

**App updates > Check for updates** compares this copy with the latest stable release on GitHub.
Turn on **Check automatically** for daily checks while the app is open and an in-app notice for each new version.
Checks are optional and off by default. They request only this app's public release address, never upload
your files or install anything. Check preferences and results are saved locally.

## Worksets and offline guide

Open **Worksets** from the sidebar or press **Ctrl+Alt+J**. Search page names,
saved worksets and the built-in guide. Press Enter to open the first matching page.
Choose **Build**, add pages in the order you use them, rearrange the steps and
save a named workset. Reopen it under **Saved** and choose a step to go there.
Press **Ctrl+Alt+J** again to pick up at the next step. A step changes the view;
it never automatically runs a command. Up to 24 worksets are stored locally in
`worksets.txt` alongside appearance settings.

To reuse inputs, drop them into the app first. **Attach last drop** adds up to
64 local paths to a draft. Saving records the paths in plain text, not the files
or unsaved changes. Review the list and use **Open inputs in this view** to send
it through the normal drop handler. Existing format and item limits still apply.
Removing a workset never removes source files.

From Hub or a shortcut, `Receipts.exe --handoff "C:\Example\input"` routes local
paths through the same import flow at startup. Use supported input types only.

## WinUI 3 and local builds

The Windows downloads use WinUI 3 and a local Rust engine. Settings and
Worksets live in `%LOCALAPPDATA%\Rusty\Receipts.WinUI`, separate from the classic app.

For a framework-dependent build, use the .NET 10 SDK, Windows App Runtime 2, stable Rust
for MSVC, Visual C++ tools and the Windows SDK:

```powershell
dotnet build .\winui\RustyReceipts.csproj -c Release -r win-x64 -p:Platform=x64
cargo test --locked --release --manifest-path .\winui\engine\Cargo.toml
```

Open `Receipts.exe` in the build output. Keep `rusty-receipts-engine.exe` and
the other output files beside it. Press **Ctrl+Alt+J** for Worksets and help.

For a self-contained build, run `.\release.ps1` from the repository root.
It checks the Rust engine, publishes the WinUI project and verifies the ZIP
under `dist`. The root Cargo project also contains the classic interface.
GitHub Actions builds x64 and ARM64, checks the installers against the ZIPs,
and publishes both formats and checksums only for the PR merge at the tip of `main`.

## Build and test

Use stable Rust (MSVC), Visual Studio C++ Build Tools, Windows SDK and PowerShell. The native app uses the vendored `pulse_ui`/eframe shell, native file dialogs, `windows` for WinRT imaging/PDF/OCR, `csv`, `chrono` and Serde. Tests use synthetic fixtures only.

```powershell
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
.\release.ps1
```

For ARM64 use `.\release.ps1 -Architecture arm64` with the corresponding Rust target and Windows build tools.
The native OCR smoke test is opt-in because OCR languages vary by Windows installation. With a Latin-script OCR profile language installed, run `cargo test --locked windows_ocr_reads_a_synthetic_pdf -- --ignored` to exercise the PDF and recognition pipeline with a generated fixture.

### Build the Windows installer

From the repository root in PowerShell 7.3 or later, with the .NET 10 SDK:

```powershell
.\release.ps1 -Architecture x64
.\installer\build.ps1 -Architecture x64
```

Use `arm64` in both commands for Windows on Arm. The installer script restores WiX 5.0.2
in a temporary folder and checks every installed file against the ZIP before writing
the MSI to `dist`.
