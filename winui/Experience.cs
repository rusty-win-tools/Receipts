using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Windows.System;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private readonly StackPanel reviewPage = new() { Spacing = 12 };
    private readonly StackPanel editorPage = new() { Spacing = 12 };
    private ulong? selectedReceipt, editedReceipt;
    private Func<bool>? draftChanged;
    private string reviewKind = "debit", reviewFilter = "";
    private bool manual;
    private int reviewGeneration;
    private bool saving;
    private ulong draftRevision;
    private readonly Dictionary<int, TextBox> searches = [];
    private bool busyInput, changingDraft, readingReceipt;
    private bool Busy => saving || pasting || busyInput || changingDraft || readingReceipt;
    private (int position, ulong id, ulong revision)? statementTarget;
    private bool unusedDebits;
    private string calendarDay = DateTime.Today.ToString("yyyy-MM-dd", System.Globalization.CultureInfo.InvariantCulture);
    private Microsoft.UI.Dispatching.DispatcherQueueTimer? dayCheck;

    private void OnEnter(TextBox box, Func<Task> action) => box.KeyDown += async (_, args) =>
    {
        if (args.Key != VirtualKey.Enter || Busy) return;
        args.Handled = true;
        await GuardAsync(action);
    };

    private async Task<JsonElement> WriteAsync(object request)
    {
        if (saving) throw new InvalidOperationException("A save is already in progress.");
        saving = true;
        try
        {
            var result = await CallAsync(request);
            if (result.ValueKind == JsonValueKind.Object && result.TryGetProperty("revision", out var version))
                draftRevision = version.GetUInt64();
            return result;
        }
        finally { saving = false; }
    }

    private async Task<ContentDialogResult> ReceiptDialog(ContentDialog dialog)
    {
        if (hostClosing || hostCheckingClose || hostDialog) return ContentDialogResult.None;
        hostDialog = true;
        try { return await dialog.ShowAsync(); }
        finally { hostDialog = false; }
    }

    private void BuildPages()
    {
        CanClosePreviewAsync = async () => !Busy && (!(hasPendingStatement || draftChanged?.Invoke() == true) ||
            await ConfirmAsync("Discard uncommitted work?", "Unsaved receipt changes and pending imports will be lost.", "Discard"));
        ReceivePathsAsync = ReviewInputs;
        EnableDrop();
        void Command(VirtualKey key, Func<Task> action) =>
            AddAccelerator(key, VirtualKeyModifiers.Control, async () => { if (!Busy) await GuardAsync(action); });
        Command(VirtualKey.N, () => StartEditor());
        Command(VirtualKey.O, ChooseStatement);
        Command(VirtualKey.I, ChooseAttachment);
        Command(VirtualKey.S, () => hostIndex == 3 && saveDraft != null ? saveDraft() : Task.CompletedTask);
        AddAccelerator(VirtualKey.F, VirtualKeyModifiers.Control, () =>
        {
            if (!Busy && searches.TryGetValue(hostIndex, out var box))
            {
                box.Focus(FocusState.Keyboard);
                box.SelectAll();
                box.StartBringIntoView();
            }
        });
        AddRegisterPage("Receipts", "\uE8A5", "receipts", ["All receipts", "Need debit", "Ambiguous", "Refund pending", "Linked", "Refund overdue"]);
        AddPage("Review", "\uE8A1", new ScrollViewer { Content = reviewPage }, () => Review(0));
        AddRegisterPage("Deadlines", "\uE823", "deadlines", ["Active", "Next 30 days", "Overdue refunds", "History", "All deadlines"]);
        AddPage("Add / edit", "\uE70F", new ScrollViewer { Content = editorPage },
            async () => { if (editorPage.Children.Count == 0) await StartEditor(show: false); });
        AddRegisterPage("Statements", "\uE8F1", "statements", ["All transactions", "Unused debits", "Unused credits", "Linked", "All debits", "All credits", "All unused"]);
        AddStatementImport();
        dayCheck = Root.DispatcherQueue.CreateTimer();
        dayCheck.Interval = TimeSpan.FromMinutes(1);
        dayCheck.Tick += (_, _) =>
        {
            if (hostIndex is < 0 or > 2 || hostClosing || hostDialog || hostCheckingClose || Busy ||
                hostIndex == 1 && !selectedReceipt.HasValue ||
                Microsoft.UI.Xaml.Input.FocusManager.GetFocusedElement(Root.XamlRoot) is TextBox or ComboBox) return;
            if (calendarDay != DateTime.Today.ToString("yyyy-MM-dd", System.Globalization.CultureInfo.InvariantCulture)) GoTo(hostIndex);
        };
        dayCheck.Start();
    }

    partial void OnPreviewClosed() => dayCheck?.Stop();

    private void AfterImport(int count)
    {
        GoTo(4);
        Notify($"Imported {count} transactions. No receipts were linked.", InfoBarSeverity.Success);
    }

    private static string Field(JsonElement data, string key) =>
        data.TryGetProperty(key, out var value) ? value.ToString() : "";

    private static string Line(JsonElement row) =>
        $"{Field(row, "date")}  ·  {Field(row, "name")}  ·  {Field(row, "amount")}";

    private ListView Transactions(string title, JsonElement rows, Func<JsonElement, Task> open)
    {
        var list = new ListView { SelectionMode = ListViewSelectionMode.None, IsItemClickEnabled = true, MaxHeight = 380 };
        AutomationProperties.SetName(list, title);
        int index = 0;
        foreach (var row in rows.EnumerateArray())
        {
            string status = Field(row, "status") + Field(row, "reason");
            if (Field(row, "refund_status") is { Length: > 0 } refund) status += $"  ·  Refund: {refund}";
            string pending = Field(row, "pending");
            if (pending.Length > 0) status += $"  ·  {pending} outstanding";
            var item = Stack(Heading($"{Field(row, "name")}   ·   {Field(row, "amount")}"), Caption($"{Field(row, "date")}   ·   {status}"));
            item.Tag = index++;
            item.Spacing = 2;
            item.Margin = new Thickness(0, 5, 0, 5);
            list.Items.Add(item);
        }
        list.ItemClick += async (_, args) => await GuardAsync(() => open(rows[(int)((StackPanel)args.ClickedItem).Tag]));
        return list;
    }

    private Button Jump(string label, int page, bool primary = false) =>
        ActionButton(label, () => { GoTo(page); return Task.CompletedTask; }, primary);

    private async Task ExportRegister()
    {
        if (Busy) return;
        saving = true;
        try
        {
            if (await OpenFolderAsync() is not string folder) return;
            var name = new TextBox { Header = "New CSV filename", Text = $"Receipts {DateTime.Now:yyyyMMdd-HHmmss}", MaxLength = 180 };
            var dialog = new ContentDialog
            {
                XamlRoot = Root.XamlRoot, Title = "Export the full register",
                Content = Stack(name, Hint("All receipts, notes, deadlines and statement matches are included. File paths and OCR previews are excluded.")),
                PrimaryButtonText = "Export", CloseButtonText = "Cancel"
            };
            if (await ReceiptDialog(dialog) != ContentDialogResult.Primary) return;
            string file = name.Text.Trim();
            if (file.Length == 0 || file.IndexOfAny(Path.GetInvalidFileNameChars()) >= 0)
                throw new InvalidDataException("Enter a new CSV filename.");
            if (!file.EndsWith(".csv", StringComparison.OrdinalIgnoreCase)) file += ".csv";
            await CallAsync(new { op = "export", path = Path.Combine(folder, file) });
            Notify($"Created {file}.", InfoBarSeverity.Success);
        }
        finally { saving = false; }
    }

    private void AddRegisterPage(string title, string glyph, string kind, string[] modes)
    {
        var panel = Stack(Caption("Reading the local preview profile…"));
        panel.Spacing = 12;
        var actions = Bar();
        if (kind != "statements") actions.Children.Add(ActionButton("Export register", ExportRegister));
        actions.Children.Add(kind == "statements" ? ActionButton("Import CSV", () =>
        {
            GoTo(5);
            return hasPendingStatement ? Task.CompletedTask : ChooseStatement();
        }, true)
            : ActionButton("New receipt", () => StartEditor(), true));
        string filter = "";
        bool refunds = false;
        int mode = 0, generation = 0, page = hostPages.Count;
        async Task Load(int offset)
        {
            int request = ++generation;
            var target = kind == "statements" ? statementTarget : null;
            if (kind == "statements" && (target.HasValue || unusedDebits))
            {
                mode = target.HasValue ? 0 : 1;
                filter = "";
                statementTarget = null;
                unusedDebits = false;
                if (target.HasValue) offset = target.Value.position / 100 * 100;
            }
            var data = await CallAsync(new { op = "list", kind, filter, mode, offset, refunds });
            if (generation != request) return;
            calendarDay = Field(data, "today");
            var rows = data.GetProperty("rows");
            if (rows.GetArrayLength() == 0 && offset > 0) { await Load(0); return; }
            panel.Children.Clear();
            Border Metric(string name, string key) => Card(Stack(Caption(name), Heading(Field(data, key))));
            if (kind == "receipts")
            {
                panel.Children.Add(Columns(Metric("Awaiting debit", "unmatched"), Metric("Refunds pending", "pending"), Metric("Refunds overdue", "overdue")));
                panel.Children.Add(Row(Jump("Import CSV", 5), Caption($"{Field(data, "receipts")} receipts   ·   {Field(data, "matched")} purchases linked"),
                    ActionButton("Start from a debit", () => { unusedDebits = true; GoTo(4); return Task.CompletedTask; })));
                panel.Children.Add(Hint("Drop a receipt or statement.  Ctrl+N New  ·  Ctrl+I Attach  ·  Ctrl+O Statement  ·  Ctrl+F Search"));
            }
            else if (kind == "deadlines")
                panel.Children.Add(Card(Stack(Heading($"{Field(data, "active")} active deadlines  ·  {Field(data, "overdue")} overdue refunds  ·  {Field(data, "today")}"),
                    Hint("The final day counts. Outstanding refunds stay active after their due date. Reminders are local to this app."))));
            else panel.Children.Add(Hint($"{Field(data, "statements")} transactions. Choose an entry to open its linked receipt, start a draft or remove the import."));
            var search = searches[page] = new TextBox { Header = "Search", Text = filter,
                PlaceholderText = kind == "receipts" ? "Vendor, note, currency or date" : "Merchant, currency or date" };
            var category = Choice("Show", modes, mode);
            category.Width = 190;
            var onlyRefunds = new CheckBox { Content = "Refunds only", IsChecked = refunds };
            async Task Filter()
            {
                filter = search.Text.Trim();
                mode = category.SelectedIndex;
                refunds = onlyRefunds.IsChecked == true;
                await Load(0);
            }
            OnEnter(search, Filter);
            var apply = ActionButton("Apply", Filter);
            apply.VerticalAlignment = VerticalAlignment.Bottom;
            panel.Children.Add(Row(category, search, apply));
            if (kind == "deadlines")
            {
                onlyRefunds.Click += async (_, _) => await GuardAsync(Filter);
                panel.Children.Add(onlyRefunds);
            }
            if (rows.GetArrayLength() == 0)
            {
                panel.Children.Add(Card(Hint(kind == "receipts" && data.GetProperty("receipts").GetInt32() == 0
                    ? "Record a purchase with New receipt, or import a statement and start from a debit. Attachments remain in their original folders."
                    : kind == "statements" && data.GetProperty("statements").GetInt32() == 0
                        ? "Import a local statement to start matching purchases and refunds." : "Nothing matches this view.")));
                return;
            }
            var list = Transactions(title, rows, async row =>
            {
                if (kind != "statements") OpenReview(row.GetProperty("id").GetUInt64(), row.GetProperty("refund").GetBoolean());
                else if (await InspectTransaction(row, data.GetProperty("revision").GetUInt64())) await Load(0);
            });
            panel.Children.Add(Card(Stack(Heading($"{Field(data, "total")} results"), list, Pager(data, Load))));
            if (target is { } selected && hostIndex == page)
            {
                int index = selected.position - offset;
                if (selected.revision != data.GetProperty("revision").GetUInt64() || index < 0 || index >= rows.GetArrayLength() ||
                    rows[index].GetProperty("id").GetUInt64() != selected.id)
                {
                    Notify("The register changed. Select the linked transaction again.");
                    return;
                }
                list.ScrollIntoView(list.Items[index]);
                if (await InspectTransaction(rows[index], selected.revision)) await Load(0);
            }
        }
        async Task Open()
        {
            try { await Load(0); }
            catch (PreviewException)
            {
                panel.Children.Clear();
                panel.Children.Add(Card(Stack(Heading("Cannot load the register"), Hint("Check the preview profile. Unreadable data will not be replaced."),
                    Bar(ActionButton("Retry", Open), ActionButton("Show data folder", ShowReceiptsFolder)))));
                throw;
            }
        }
        AddPage(title, glyph, new ScrollViewer { Content = panel }, Open, actions);
    }

    private async Task<bool> InspectTransaction(JsonElement row, ulong revision)
    {
        bool linked = row.GetProperty("owner").ValueKind == JsonValueKind.Number;
        bool debit = row.GetProperty("debit").GetBoolean();
        var batch = row.GetProperty("batch").GetUInt64();
        int count = row.GetProperty("count").GetInt32();
        int linkedCount = row.GetProperty("linked_count").GetInt32();
        var dialog = new ContentDialog
        {
            XamlRoot = Root.XamlRoot, Title = Field(row, "status"),
            Content = Hint($"{Line(row)}\n\nImport #{batch} contains {count} transactions." +
                (linkedCount > 0 ? $" Unlink its {linkedCount} matched entries before removing it." : "") +
                (!debit && !linked ? "\n\nApply unused credits under Review → Refund credits." : "")),
            PrimaryButtonText = linked ? "Open receipt" : debit ? "Create receipt" : "",
            SecondaryButtonText = linkedCount == 0 ? "Remove import" : "", CloseButtonText = "Cancel"
        };
        if (Busy || hostDialog) return false;
        var action = await ReceiptDialog(dialog);
        if (action == ContentDialogResult.Primary)
        {
            if (linked) OpenReview(row.GetProperty("owner").GetUInt64(), !debit);
            else await StartEditor(tx: row.GetProperty("id").GetUInt64());
        }
        else if (action == ContentDialogResult.Secondary && await ConfirmAsync($"Remove import #{batch}?",
            $"Remove all {count} transactions and clear pending statement previews? Unlink matched rows first. Receipts and source files are kept.", "Remove import"))
        {
            await WriteAsync(new { op = "remove_batch", revision, id = batch, count, confirmed = true });
            EmptyImport();
            return true;
        }
        return false;
    }

    private void OpenReview(ulong id, bool refund = false)
    {
        selectedReceipt = id;
        reviewKind = refund ? "credit" : "debit";
        reviewFilter = "";
        manual = false;
        GoTo(1);
    }

    private async Task Review(int offset)
    {
        int generation = ++reviewGeneration;
        if (selectedReceipt is not ulong id)
        {
            searches.Remove(1);
            reviewPage.Children.Clear();
            reviewPage.Children.Add(Card(Stack(Heading("Select a purchase"), Hint("Open a receipt to match a debit or apply refund credits."),
                Bar(Jump("Choose receipt", 0, true), ActionButton("New receipt", () => StartEditor())))));
            return;
        }
        var kind = reviewKind;
        var data = await CallAsync(new { op = "review", id, kind, manual, filter = reviewFilter, offset });
        if (reviewGeneration != generation) return;
        calendarDay = Field(data, "today");
        var rows = data.GetProperty("rows");
        if (rows.GetArrayLength() == 0 && offset > 0) { await Review(0); return; }
        ulong revision = data.GetProperty("revision").GetUInt64();
        reviewPage.Children.Clear();
        var remove = ActionButton("Delete receipt", async () =>
        {
            if (Busy) return;
            if (editedReceipt == id && draftChanged?.Invoke() == true)
            {
                GoTo(3);
                Notify("Save or cancel your draft before deleting the receipt.", InfoBarSeverity.Warning);
                return;
            }
            if (!await ConfirmAsync($"Delete receipt #{id}?", $"{Line(data)}\n\nRemove this receipt and its links? Original files and statement transactions stay in place.", "Delete")) return;
            await WriteAsync(new { op = "delete", revision, id, confirmed = true });
            if (editedReceipt == id) ResetEditor();
            selectedReceipt = null;
            reviewPage.Children.Clear();
            GoTo(0);
        });
        var summary = Stack(Heading($"#{id}  ·  {Line(data)}"),
            Hint($"Purchase: {Field(data, "status")}" + (data.GetProperty("returned").GetBoolean() ? "   ·   Returned" : "")),
            Bar(ActionButton("Edit receipt", () => StartEditor(id)), remove, Jump("All receipts", 0)));
        if (Field(data, "status") == "Amount differs")
            summary.Children.Add(Hint("The linked debit differs from this receipt. Correct the total or unlink it to choose another debit."));
        if (Field(data, "note").Length > 0) summary.Children.Add(Hint(Field(data, "note")));
        if (Field(data, "reference") is { Length: > 0 } reference)
        {
            summary.Children.Add(Hint($"File reference: {reference}"));
            summary.Children.Add(ActionButton("Show in folder", () => ShowAttachment(reference)));
        }
        foreach (var deadline in data.GetProperty("deadlines").EnumerateArray()) summary.Children.Add(Hint(deadline.ToString()));
        if (data.GetProperty("has_refund").GetBoolean())
        {
            string label = $"Refund: {Field(data, "expected")} expected   ·   {Field(data, "received")} received   ·   {Field(data, "pending")} outstanding";
            var progress = new ProgressBar { Value = data.GetProperty("progress").GetInt32(), Maximum = 100 };
            AutomationProperties.SetName(progress, label);
            summary.Children.Add(Hint(label));
            summary.Children.Add(progress);
        }
        reviewPage.Children.Add(Card(summary));
        var tabs = Choice("Review", ["Purchase debit", "Refund credits", "Linked entries"], kind switch { "credit" => 1, "linked" => 2, _ => 0 });
        tabs.Width = 170;
        var all = new CheckBox { Content = "Manual", IsChecked = manual, VerticalAlignment = VerticalAlignment.Bottom };
        var search = searches[1] = new TextBox { Header = "Merchant or date", Text = reviewFilter };
        async Task Refresh()
        {
            reviewKind = tabs.SelectedIndex switch { 1 => "credit", 2 => "linked", _ => "debit" };
            manual = reviewKind != "linked" && all.IsChecked == true;
            reviewFilter = search.Text.Trim();
            await Review(0);
        }
        OnEnter(search, Refresh);
        all.IsEnabled = kind != "linked";
        tabs.SelectionChanged += (_, _) => all.IsEnabled = tabs.SelectedIndex != 2;
        var refresh = ActionButton("Show", Refresh, true);
        refresh.VerticalAlignment = VerticalAlignment.Bottom;
        var controls = Bar(all, refresh);
        controls.VerticalAlignment = VerticalAlignment.Bottom;
        reviewPage.Children.Add(Row(tabs, search, controls));
        reviewPage.Children.Add(Bar(Jump("Statements", 4), Jump("Import CSV", 5)));
        async Task ManageLink(JsonElement row)
        {
            if (Busy || generation != reviewGeneration) return;
            ulong tx = row.GetProperty("id").GetUInt64();
            var prompt = new ContentDialog
            {
                XamlRoot = Root.XamlRoot, Title = $"Linked transaction #{tx}",
                Content = Hint($"Receipt #{id}   {Line(data)}\n\nStatement   {Line(row)}\n{Field(row, "reason")}\n\nUnlinking releases the entry for matching again. The receipt and statement are kept."),
                PrimaryButtonText = "Unlink", SecondaryButtonText = "Show in Statements", CloseButtonText = "Cancel"
            };
            var result = await ReceiptDialog(prompt);
            if (result == ContentDialogResult.Secondary)
            {
                statementTarget = (row.GetProperty("position").GetInt32(), tx, revision);
                GoTo(4);
                return;
            }
            if (result != ContentDialogResult.Primary) return;
            await WriteAsync(new { op = "unlink", id, tx, revision, confirmed = true });
            await Review(0);
            Notify("Link removed.", InfoBarSeverity.Success);
        }
        var applied = data.GetProperty("applied");
        int linkedCount = data.GetProperty("applied_count").GetInt32();
        if (linkedCount != 0)
        {
            var entries = Transactions("Applied transactions", applied, ManageLink);
            entries.MaxHeight = 165;
            var links = Stack(Heading(kind == "debit" ? "Linked purchase" : $"Applied credits  ·  {linkedCount}"),
                Caption("Select a transaction to unlink or see it in Statements."), entries);
            if (linkedCount > applied.GetArrayLength())
                links.Children.Add(ActionButton("See all linked transactions", async () =>
                {
                    reviewKind = "linked";
                    reviewFilter = "";
                    manual = false;
                    await Review(0);
                }));
            reviewPage.Children.Add(Card(links));
        }
        if (kind == "debit" && data.GetProperty("linked").GetBoolean()) return;
        if (kind == "credit" && !data.GetProperty("has_refund").GetBoolean())
        {
            reviewPage.Children.Add(Card(Stack(Hint("Add an expected refund amount and due date before applying credits."),
                ActionButton("Add expected refund", () => StartEditor(id)))));
            return;
        }
        if (kind == "credit" && data.GetProperty("complete").GetBoolean())
        {
            reviewPage.Children.Add(Card(Hint("Reconciled in full. All expected credit has been received.")));
            return;
        }
        if (kind != "linked")
            reviewPage.Children.Add(Heading($"{Field(data, "suggestions")} suggested  ·  {Field(data, "eligible")} eligible  ·  {Field(data, "total")} shown after filtering"));
        if (data.GetProperty("suggestions").GetInt32() > 1 || kind == "debit" && Field(data, "status") == "Ambiguous")
            reviewPage.Children.Add(new InfoBar { IsOpen = true, IsClosable = false, Severity = InfoBarSeverity.Warning,
                Title = "Ambiguous match", Message = "Multiple matches or competing receipts. Check the statement date, amount and vendor before linking." });
        reviewPage.Children.Add(Hint((kind, manual) switch
        {
            ("linked", _) => "Select a transaction to unlink it or show it in Statements.",
            ("credit", true) => "Unused credits in this currency, no earlier than purchase and no larger than the outstanding balance.",
            ("credit", false) => "Within 30 days of the due date. Partial credits also need a related vendor. Use Manual to review other eligible credits.",
            ("debit", true) => "All unused debits in this currency, including amount or date differences.",
            _ => "Exact totals within seven days of purchase. Vendor and date determine the ranking. Use Manual for other debits."
        }));
        if (rows.GetArrayLength() == 0)
        {
            reviewPage.Children.Add(Card(Hint("No matching entries. Check the statement, filter and receipt details.")));
            return;
        }
        var list = Transactions("Review transactions", rows, async row =>
        {
            if (Busy || generation != reviewGeneration) return;
            if (kind == "linked") { await ManageLink(row); return; }
            ulong tx = row.GetProperty("id").GetUInt64();
            if (!await ConfirmAsync($"Link transaction #{tx}?", $"Receipt #{id}   {Line(data)}\n\nStatement   {Line(row)}\n{Field(row, "reason")}\n\nThis changes local tracking only.", "Link")) return;
            await WriteAsync(new { op = "link", id, tx, kind, revision, confirmed = true });
            await Review(0);
            Notify("Transaction linked.", InfoBarSeverity.Success);
        });
        reviewPage.Children.Add(Card(Stack(list, Pager(data, Review))));
    }
}
