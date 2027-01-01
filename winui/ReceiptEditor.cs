using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using System.Text.Json;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private int draftGeneration;
    private Func<string, Task<bool>>? attachDraft;
    private Func<Task>? saveDraft;
    private Func<object>? draftFields;

    private void ResetEditor()
    {
        draftGeneration++;
        draftChanged = null;
        draftFields = null;
        saveDraft = null;
        attachDraft = null;
        editedReceipt = null;
        editorPage.Children.Clear();
    }

    private async Task StartEditor(ulong? id = null, ulong? tx = null, bool show = true)
    {
        if (Busy) return;
        changingDraft = true;
        try { await LoadEditor(id, tx, show); }
        finally { changingDraft = false; }
    }

    private async Task LoadEditor(ulong? id, ulong? tx, bool show)
    {
        if (draftChanged?.Invoke() == true &&
            !await ConfirmAsync("Discard the current draft?", "Unsaved receipt edits will be lost.", "Discard")) return;
        var prior = draftFields?.Invoke();
        var data = await CallAsync(new { op = "draft", id, tx });
        if (!Equals(prior, draftFields?.Invoke())) { Notify("Your draft changed while loading. Its edits were kept."); return; }
        ResetEditor();
        int generation = draftGeneration;
        editedReceipt = id;
        draftRevision = data.GetProperty("revision").GetUInt64();
        TextBox Box(string name, string header, int max = 10) => new() { Header = header, Text = Field(data, name), MaxLength = max };
        var vendor = Box("vendor", "Vendor", 512);
        var purchase = Box("purchase", "Purchase date");
        var total = Box("total", "Total", 80);
        var code = Box("code", "Currency", 3);
        total.PlaceholderText = "0.00";
        total.TextAlignment = TextAlignment.Right;
        code.PlaceholderText = "Three-letter code";
        var note = new TextBox { Header = "Notes", AcceptsReturn = true, Text = Field(data, "note"),
            MaxLength = 4096, TextWrapping = TextWrapping.Wrap, Height = 105 };
        var returnBy = Box("return_by", "Return by");
        var warranty = Box("warranty", "Warranty ends");
        var returned = new CheckBox { Content = "Already returned", IsChecked = data.TryGetProperty("returned", out var done) && done.GetBoolean() };
        var expected = Box("expected", "Expected refund", 80);
        expected.TextAlignment = TextAlignment.Right;
        var due = Box("due", "Refund due");
        foreach (var date in new[] { purchase, returnBy, warranty, due }) date.PlaceholderText = "YYYY-MM-DD";
        string? reference = Field(data, "reference") is { Length: > 0 } path ? path : null;
        var selectedFile = Hint(reference ?? "No file attached");
        selectedFile.IsTextSelectionEnabled = true;
        var ocrText = new TextBox { Header = "Recognized text · not saved", AcceptsReturn = true,
            TextWrapping = TextWrapping.Wrap, IsReadOnly = true, Height = 225, Visibility = Visibility.Collapsed };
        var useVendor = ActionButton("First line as vendor", () =>
        {
            if (string.IsNullOrWhiteSpace(vendor.Text))
                vendor.Text = ocrText.Text.Split(['\r', '\n'], StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries).FirstOrDefault() ?? "";
            else Notify("The vendor already has a value. Clear it first.");
            return Task.CompletedTask;
        });
        var useSelection = ActionButton("Append selection to notes", () =>
        {
            string addition = ocrText.SelectedText.Trim();
            if (addition.Length == 0) { Notify("Select part of the recognized text first."); return Task.CompletedTask; }
            string updated = string.IsNullOrWhiteSpace(note.Text) ? addition : $"{note.Text}\r\n{addition}";
            if (System.Text.Encoding.UTF8.GetByteCount(updated) > 4096)
                throw new InvalidDataException("The selection would exceed the note limit of 4,096 bytes.");
            note.Text = updated;
            return Task.CompletedTask;
        });
        var ocrActions = RustyUi.Toolbar(useVendor, useSelection);
        ocrActions.Visibility = Visibility.Collapsed;
        var attach = ActionButton(reference == null ? "Choose photo or PDF" : "Change file", ChooseAttachment);
        var showInFolder = ActionButton("Show in folder", () => reference == null ? Task.CompletedTask : ShowAttachment(reference));
        var fileTools = RustyUi.Toolbar(showInFolder);
        fileTools.Visibility = ShowIf(reference != null);
        void Attach(string? file)
        {
            reference = file;
            selectedFile.Text = file ?? "No file attached";
            ocrText.Text = "";
            attach.Content = file == null ? "Choose photo or PDF" : "Change file";
            fileTools.Visibility = ShowIf(file != null);
            ocrText.Visibility = ocrActions.Visibility = Visibility.Collapsed;
        }
        attachDraft = async file =>
        {
            if (reference == file) return true;
            if (reference != null && !await ConfirmAsync("Change file reference?", $"Use {file} instead of {reference}? The original stays in place.", "Change")) return false;
            if (generation != draftGeneration) return false;
            Attach(file);
            return true;
        };
        var read = ActionButton("Read text offline", async () =>
        {
            if (Busy) return;
            if (reference == null) { Notify("Choose an image or PDF first."); return; }
            CheckLocal(reference);
            var source = reference;
            Notify("Reading locally with Windows OCR…");
            readingReceipt = true;
            try
            {
                var response = await CallAsync(new { op = "ocr", path = source });
                if (source != reference || generation != draftGeneration) return;
                ocrText.Text = response.ToString();
                ocrText.Visibility = ocrActions.Visibility = Visibility.Visible;
                ocrText.StartBringIntoView();
                Notify("Review the recognized text. No amount or date was applied.");
            }
            finally { readingReceipt = false; }
        });
        var detach = ActionButton("Detach", () => { if (!Busy) Attach(null); return Task.CompletedTask; });
        fileTools.Children.Add(read);
        fileTools.Children.Add(detach);
        object Fields() => new
        {
            vendor = vendor.Text, purchase = purchase.Text, total = total.Text, code = code.Text,
            note = note.Text, reference, return_by = returnBy.Text, returned = returned.IsChecked == true,
            warranty = warranty.Text, expected = expected.Text, due = due.Text
        };
        object original = Fields();
        draftFields = Fields;
        draftChanged = () => tx.HasValue || !original.Equals(Fields());
        async Task Commit()
        {
            var fields = Fields();
            ulong revision = draftRevision;
            var result = await WriteAsync(new { op = "save", id, revision, fields, source_tx = tx });
            if (result.TryGetProperty("duplicate", out var duplicate))
            {
                if (!await ConfirmAsync("Possible duplicate", $"Receipt #{duplicate} has matching purchase details or the same file. Save this as a separate purchase?", "Save anyway")) return;
                result = await WriteAsync(new { op = "save", id, revision, fields, source_tx = tx, confirm_duplicate = duplicate.GetUInt64() });
            }
            if (generation != draftGeneration) return;
            editedReceipt = id = result.GetProperty("id").GetUInt64();
            original = fields;
            tx = null;
            if (!fields.Equals(Fields())) { Notify("Saved. Later edits are not yet saved."); return; }
            ResetEditor();
            bool linked = false;
            try
            {
                if (result.TryGetProperty("offer", out var offer))
                {
                    var source = offer.GetProperty("source");
                    string warning = offer.GetProperty("different").GetBoolean()
                        ? "\n\nAmounts differ. Linking keeps the receipt total and flags the difference." : "";
                    if (await ConfirmAsync("Link the original debit?",
                        $"Saved receipt #{id}   {Line(offer)}\n\nStatement   {Line(source)}{warning}\n\nCancel keeps the receipt without linking.", "Link"))
                    {
                        await WriteAsync(new { op = "link", revision = result.GetProperty("revision").GetUInt64(),
                            id, tx = source.GetProperty("id").GetUInt64(), kind = "debit", confirmed = true });
                        linked = true;
                    }
                }
            }
            finally { OpenReview(id.Value); }
            Notify(linked ? "Receipt saved and debit linked." : "Receipt saved. Review links separately.", InfoBarSeverity.Success);
        }
        async Task Save()
        {
            if (Busy || generation != draftGeneration) return;
            changingDraft = true;
            try { await Commit(); }
            finally { changingDraft = false; }
        }
        saveDraft = Save;
        var save = ActionButton("Save receipt", Save, true);
        ToolTipService.SetToolTip(save, "Save receipt (Ctrl+S)");
        var cancel = ActionButton("Cancel", async () =>
        {
            if (Busy) return;
            if (draftChanged?.Invoke() == true && !await ConfirmAsync("Discard your draft?", "Unsaved edits will be lost.", "Discard")) return;
            ResetEditor();
            GoTo(0);
        });
        editorPage.Children.Add(Row(Heading(id.HasValue ? $"Receipt #{id}" : "New receipt"), new Grid(), RustyUi.Toolbar(cancel, save)));
        if (tx.HasValue) editorPage.Children.Add(Hint("Prefilled from a debit. Saving this receipt does not link the transaction."));
        var purchaseFields = Card(Stack(vendor, RustyUi.Tiles(new[] { purchase, total, code }, 132, 3), note,
            Hint("Use a positive amount with a decimal point. Enter dates as YYYY-MM-DD.")));
        var dates = Card(Stack(Heading("Deadlines and refund"), RustyUi.Pair(returnBy, warranty, 330), returned,
            RustyUi.Pair(expected, due, 330), Hint("Leave both refund fields empty if no refund is expected.")));
        var originalReceipt = Card(Stack(Heading("Original receipt"), selectedFile, attach, fileTools,
            Hint("Drop a photo or PDF, or attach with Ctrl+I. Only the reference is saved. OCR reads one image or the first PDF page, up to 32 MiB."),
            ocrText, ocrActions));
        originalReceipt.VerticalAlignment = VerticalAlignment.Top;
        editorPage.Children.Add(RustyUi.Pair(Stack(purchaseFields, dates), originalReceipt, 780, 1.15));
        if (show) GoTo(3);
    }
}
