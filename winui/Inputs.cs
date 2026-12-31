using Windows.ApplicationModel.DataTransfer;
using Windows.Storage;
using Windows.System;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private Task ChooseStatement() => ChooseInput(".csv", ".tsv");

    private Task ChooseAttachment() => ChooseInput(".pdf", ".jpg", ".jpeg", ".png", ".bmp", ".webp", ".tif", ".tiff", ".heic");

    private async Task ChooseInput(params string[] extensions)
    {
        if (Busy) return;
        busyInput = true;
        string? path;
        try { path = await OpenFileAsync(extensions); }
        finally { busyInput = false; }
        if (path != null) await ReviewInputs([path]);
    }

    private static void CheckLocal(string path)
    {
        if (!LocalInputPaths([path]))
            throw new InvalidDataException("Choose a file on a local drive.");
    }

    private async Task ReviewInputs(string[] paths)
    {
        if (Busy) throw new InvalidOperationException("Finish the current action before choosing a file.");
        if (paths is not [var path]) throw new InvalidDataException("Choose only one receipt or statement at a time.");
        CheckLocal(path);
        busyInput = true;
        try
        {
            if (Path.GetExtension(path).ToLowerInvariant() is ".csv" or ".tsv")
            {
                if (!await ReplaceStatement()) return;
                MapStatement(await CallAsync(new { op = "read_statement", paths }));
                GoTo(5);
                return;
            }
            var result = await CallAsync(new { op = "attach", paths });
            if (attachDraft == null) await LoadEditor(null, null, false);
            if (attachDraft != null && await attachDraft(path))
            {
                GoTo(3);
                Notify(result.GetProperty("ocr").GetBoolean()
                    ? "Attached to this draft. Save the receipt to keep the reference."
                    : "Reference attached. OCR requires a file of 32 MiB or less.");
            }
        }
        finally { busyInput = false; }
    }

    private async Task ShowAttachment(string path)
    {
        CheckLocal(path);
        await CallAsync(new { op = "attach", paths = new[] { path } });
        var file = await StorageFile.GetFileFromPathAsync(path);
        var folder = await file.GetParentAsync();
        var options = new FolderLauncherOptions();
        options.ItemsToSelect.Add(file);
        if (folder == null || !await Launcher.LaunchFolderAsync(folder, options))
            throw new IOException("Windows could not show the receipt in its folder.");
    }

    private static async Task ShowReceiptsFolder()
    {
        string path = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Rusty", "Receipts.WinUI");
        var folder = await StorageFolder.GetFolderFromPathAsync(path);
        if (!await Launcher.LaunchFolderAsync(folder)) throw new IOException("Could not show the Receipts preview folder.");
    }

    private void EnableDrop()
    {
        Root.AllowDrop = true;
        Root.DragOver += (_, args) =>
        {
            if (!args.DataView.Contains(StandardDataFormats.StorageItems)) return;
            args.Handled = true;
            args.AcceptedOperation = Busy || hostDialog ? DataPackageOperation.None : DataPackageOperation.Copy;
            args.DragUIOverride.Caption = "Attach to a draft or review a statement";
        };
        Root.Drop += async (_, args) =>
        {
            if (!args.DataView.Contains(StandardDataFormats.StorageItems)) return;
            args.Handled = true;
            if (Busy || hostDialog || hostCheckingClose) return;
            await GuardAsync(async () =>
            {
                string path;
                var deferral = args.GetDeferral();
                try
                {
                    var items = await args.DataView.GetStorageItemsAsync();
                    if (items.Count != 1 || items[0] is not StorageFile file || string.IsNullOrWhiteSpace(file.Path))
                        throw new InvalidDataException("Drop one local receipt or statement, not a folder.");
                    path = file.Path;
                }
                finally { deferral.Complete(); }
                if (!hostClosing && !hostCheckingClose && !hostDialog) await ReviewInputs([path]);
            });
        };
    }
}
