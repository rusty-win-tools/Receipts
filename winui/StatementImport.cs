using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private readonly StackPanel statementImport = new() { Spacing = 14 };
    private bool hasPendingStatement;
    private bool pasting;

    private Task<bool> ReplaceStatement() => hasPendingStatement
        ? ConfirmAsync("Replace this preview?", "Pending rows and column mappings will be discarded.", "Replace")
        : Task.FromResult(true);

    private static StackPanel Stack(params UIElement[] elements)
    {
        var panel = new StackPanel { Spacing = 8 };
        foreach (var element in elements) panel.Children.Add(element);
        return panel;
    }

    private static ComboBox Choice(string header, string[] items, int selected = 0) => new()
    {
        Header = header, ItemsSource = items, SelectedIndex = selected, HorizontalAlignment = HorizontalAlignment.Stretch
    };

    private static TextBlock Hint(string text)
    {
        var note = Caption(text);
        note.TextWrapping = TextWrapping.Wrap;
        note.TextTrimming = TextTrimming.None;
        note.VerticalAlignment = VerticalAlignment.Center;
        return note;
    }

    private Panel Pager(JsonElement page, Func<int, Task> load)
    {
        int start = page.GetProperty("offset").GetInt32(), total = page.GetProperty("total").GetInt32();
        int end = start + page.GetProperty("rows").GetArrayLength();
        var result = RustyUi.Toolbar(Caption(total == 0 ? "No matches" : $"{start + 1:N0}–{end:N0} of {total:N0}"));
        if (total > 100)
        {
            var previous = ActionButton("Previous", () => load(Math.Max(0, start - 100)));
            var next = ActionButton("Next", () => load(end));
            previous.IsEnabled = start > 0;
            next.IsEnabled = end < total;
            result.Children.Add(previous);
            result.Children.Add(next);
        }
        if (total > 200)
        {
            int pages = (total + 99) / 100;
            var jump = new TextBox { Text = (start / 100 + 1).ToString(), Width = 72, MaxLength = 7 };
            AutomationProperties.SetName(jump, $"Page number, 1 to {pages}");
            Task Go() => int.TryParse(jump.Text, out int page) && page > 0 && page <= pages
                ? load((page - 1) * 100) : throw new InvalidDataException($"Choose a page from 1 to {pages}.");
            OnEnter(jump, Go);
            result.Children.Add(jump);
            result.Children.Add(ActionButton($"Go / {pages}", Go));
        }
        return result;
    }

    private void AddStatementImport()
    {
        EmptyImport();
        AddPage("Import CSV", "\uE896", new ScrollViewer { Content = statementImport }, commands:
            RustyUi.Toolbar(ActionButton("Paste CSV", async () =>
            {
                if (Busy) return;
                var input = new TextBox { Header = "Paste rows including column headers", AcceptsReturn = true,
                    Height = 220, TextWrapping = TextWrapping.NoWrap, PlaceholderText = "Date,Merchant,Amount,Currency" };
                ScrollViewer.SetHorizontalScrollBarVisibility(input, ScrollBarVisibility.Auto);
                var error = Hint("");
                var dialog = new ContentDialog { XamlRoot = Root.XamlRoot, Title = "Statement text",
                    Content = Stack(input, error), PrimaryButtonText = "Map columns", CloseButtonText = "Cancel" };
                pasting = true;
                try
                {
                    while (await ReceiptDialog(dialog) == ContentDialogResult.Primary && await ReplaceStatement())
                    {
                        try { MapStatement(await CallAsync(new { op = "read_statement", text = input.Text })); break; }
                        catch (PreviewException ex) when (!ex.Disconnected) { error.Text = ex.Message; }
                    }
                }
                finally { pasting = false; }
            }), ActionButton("Choose file", ChooseStatement, true)));
    }

    private void EmptyImport()
    {
        hasPendingStatement = false;
        statementImport.Children.Clear();
        statementImport.Children.Add(RustyUi.Empty("\uE896", "Drop a local statement here",
            "Choose a file (Ctrl+O) or paste rows with headers. Use a UTF-8 CSV or TSV with commas, semicolons or tabs."));
        statementImport.Children.Add(Hint("Up to 16 MiB and 100,000 rows. Only mapped fields are saved after confirmation. Importing does not link receipts."));
    }

    private void MapStatement(JsonElement sheet)
    {
        hasPendingStatement = true;
        long ticket = sheet.GetProperty("ticket").GetInt64();
        var headers = sheet.GetProperty("headers").EnumerateArray().Select((h, i) => $"{i + 1}  ·  {h}").ToArray();
        var samples = sheet.GetProperty("samples");
        var fields = new Dictionary<string, ComboBox>();
        StackPanel Column(string key, string header)
        {
            var guess = sheet.GetProperty(key);
            int selected = guess.ValueKind == JsonValueKind.Number ? guess.GetInt32() : -1;
            var field = Choice(header, [key == "currency" ? "Use one code" : "Choose…", .. headers], selected + 1);
            fields[key] = field;
            var example = Hint("");
            example.MaxLines = 2;
            example.TextTrimming = TextTrimming.CharacterEllipsis;
            void Sample()
            {
                example.Text = field.SelectedIndex > 0 ? $"First row: {samples[field.SelectedIndex - 1]}" : "";
                ToolTipService.SetToolTip(example, example.Text);
                AutomationProperties.SetHelpText(field, example.Text);
            }
            field.SelectionChanged += (_, _) => Sample();
            Sample();
            return Stack(field, example);
        }
        var date = Column("date", "Date");
        var merchant = Column("merchant", "Merchant or description");
        var currency = Column("currency", "Currency");
        var amount = Column("amount", "Amount / debit");
        var credit = Column("credit", "Credit");
        var order = Choice("Date order", ["Year / month / day", "Month / day / year", "Day / month / year"]);
        var sign = Choice("Spending is", ["Negative", "Positive", "Debit / credit columns"], sheet.GetProperty("sign").GetInt32());
        var point = Choice("Decimal mark", ["Point   1,234.56", "Comma   1.234,56"]);
        var code = new TextBox { Header = "Single currency", PlaceholderText = "e.g. EUR", MaxLength = 3 };
        var repeats = new CheckBox { Content = new TextBlock { Text = "Keep identical charges in this statement as separate rows", TextWrapping = TextWrapping.Wrap } };
        var splitHint = Hint("The column determines direction regardless of sign. Only one side may be nonzero.");
        void Update()
        {
            credit.Visibility = splitHint.Visibility = ShowIf(sign.SelectedIndex == 2);
            fields["amount"].Header = sign.SelectedIndex == 2 ? "Debit" : "Amount";
            code.IsEnabled = fields["currency"].SelectedIndex == 0;
        }
        sign.SelectionChanged += (_, _) => Update();
        fields["currency"].SelectionChanged += (_, _) => Update();
        Update();
        var identity = Stack(Heading("Transaction details"), merchant, RustyUi.Pair(date, order, 365),
            RustyUi.Pair(currency, code, 365), Hint("Use a single code only if every row uses that currency."));
        var charges = Stack(Heading("Amounts"), RustyUi.Pair(sign, point, 365), amount, credit, splitHint, repeats);
        var mapping = Stack(RustyUi.Pair(identity, charges, 780));
        var preview = Stack();
        string[] breakdown = [];
        void ShowPreview(JsonElement result)
        {
            ticket = result.GetProperty("ticket").GetInt64();
            int count = result.GetProperty("total").GetInt32();
            int debits = result.GetProperty("debits").GetInt32();
            mapping.Visibility = Visibility.Collapsed;
            preview.Children.Clear();
            preview.Children.Add(RustyUi.Toolbar(Heading($"{count:N0} new transactions"),
                RustyUi.Badge($"{debits:N0} debits"), RustyUi.Badge($"{count - debits:N0} credits")));
            if (result.TryGetProperty("totals", out var totals)) breakdown = totals.EnumerateArray().Select(v => v.ToString()).ToArray();
            if (breakdown.Length > 3)
            {
                var amounts = new ListView { ItemsSource = breakdown, MaxHeight = 148, SelectionMode = ListViewSelectionMode.None };
                AutomationProperties.SetName(amounts, "Debit and credit totals by currency");
                preview.Children.Add(new Expander { Header = $"Review all {breakdown.Length} currencies", Content = amounts,
                    HorizontalAlignment = HorizontalAlignment.Stretch });
            }
            else if (breakdown.Length > 0) preview.Children.Add(Hint(string.Join("\n", breakdown)));
            preview.Children.Add(Hint($"Skipped: {result.GetProperty("existing")} already imported, {result.GetProperty("repeated")} repeated, {result.GetProperty("zero")} zero. Check dates and signs. Purchases should be negative."));
            var edit = ActionButton("Edit columns", () =>
            {
                preview.Children.Clear();
                mapping.Visibility = Visibility.Visible;
                return Task.CompletedTask;
            });
            var commit = ActionButton($"Import {count}", async () =>
            {
                if (Busy || !await ConfirmAsync("Import transactions?", $"Save {count} new transactions in the local profile? No receipts will be linked. Source files stay unchanged.", "Import")) return;
                await WriteAsync(new { op = "commit", ticket = result.GetProperty("ticket").GetInt64(), revision = result.GetProperty("revision").GetUInt64(), confirmed = true });
                EmptyImport();
                AfterImport(count);
            }, true);
            commit.IsEnabled = count > 0;
            preview.Children.Add(RustyUi.Toolbar(edit, commit));
            if (count == 0)
            {
                preview.Children.Add(RustyUi.Empty("\uE8F1", "Nothing new to import",
                    "Review skipped rows, edit the column mapping or choose another statement."));
                return;
            }
            preview.Children.Add(Transactions("Proposed transactions, debits shown as negative",
                result.GetProperty("rows"), null, "preview"));
            preview.Children.Add(Pager(result, async offset => ShowPreview(await CallAsync(new { op = "preview_page", ticket, offset }))));
        }
        int Index(string key) => fields[key].SelectedIndex - 1;
        mapping.Children.Add(ActionButton("Check and preview", async () =>
        {
            var result = await CallAsync(new
            {
                op = "preview_statement", ticket,
                date = Index("date"), merchant = Index("merchant"), currency = Index("currency"),
                amount = Index("amount"), credit = Index("credit"), code = code.Text,
                sign = sign.SelectedIndex, order = order.SelectedIndex, comma = point.SelectedIndex == 1,
                repeats = repeats.IsChecked == true
            });
            ShowPreview(result);
        }, true));
        statementImport.Children.Clear();
        var discard = ActionButton("Discard preview", async () =>
        {
            if (Busy || !await ConfirmAsync("Discard preview?", "The current mapping and proposed rows will be cleared.", "Discard")) return;
            await CallAsync(new { op = "clear_import", ticket });
            EmptyImport();
        });
        statementImport.Children.Add(Row(RustyUi.Badge($"{sheet.GetProperty("count")} rows"),
            Hint($"{sheet.GetProperty("name")}   ·   {sheet.GetProperty("delimiter")}"), discard));
        statementImport.Children.Add(Card(Stack(mapping, preview)));
    }
}
