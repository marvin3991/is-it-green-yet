using System.Globalization;
using IsItGreenYet.Core.Engine;
using IsItGreenYet.Core.GitHub;
using IsItGreenYet.Core.Localization;

namespace IsItGreenYet.Golden;

/// <summary>兩種語言（Windows 的說法）的整張字串表。</summary>
internal sealed class TextTableGolden : IGolden
{
    public string Name => "text_table";

    public IEnumerable<object> Lines() => typeof(TextTable).GetProperties().Select(property => (object)new
    {
        name = property.Name,
        chinese = (string)property.GetValue(UiText.Of(AppLanguage.TraditionalChinese))!,
        english = (string)property.GetValue(UiText.Of(AppLanguage.English))!,
    });
}

/// <summary>填入參數、單複數、資料庫重建的提示，以及第一次執行的預設語言。</summary>
internal sealed class UiTextGolden : IGolden
{
    private static readonly long[] Counts = [0, 1, 2, -1, 12345, long.MaxValue, long.MinValue];

    private static readonly string[] Arguments = ["", "x", "{0}", "{1}", "{", "}", "{{0}}", "中文😀", "a\r\nb"];

    public string Name => "ui_text";

    public IEnumerable<object> Lines()
    {
        foreach (var format in new[] { "", "沒有參數", "{0}", "{1}{0}", "{0} · {0}／{1}", "前{0}中{1}後", "{1}" })
        {
            foreach (var first in Arguments)
            {
                foreach (var second in new[] { "y", "{0}" })
                {
                    yield return new { format, args = new[] { first, second }, text = UiText.Format(format, first, second) };
                }
            }
        }

        foreach (var count in Counts)
        {
            yield return new { count, text = UiText.Plural(count, "{0} one {1}", "{0} other {1}", "m") };
        }

        foreach (var backup in new[] { null, "", "cache.db.corrupt-20261223000000.bak", "{0}" })
        {
            yield return new
            {
                rebuilt = true, backup, chinese = UiText.DatabaseRebuilt(backup, AppLanguage.TraditionalChinese), english = UiText.DatabaseRebuilt(backup, AppLanguage.English),
            };
        }

        // 不隨作業系統的語言資料改變：固定列出，不用 GetCultures。
        foreach (var culture in new[]
                 {
                     "", "zh", "zh-TW", "zh-CN", "zh-HK", "zh-MO", "zh-SG", "zh-Hans", "zh-Hant", "zh-Hans-CN", "zh-Hant-TW", "zh-Hant-HK", "yue", "yue-HK", "ii-CN", "bo-CN", "ug-CN", "nan-TW",
                     "en", "en-US", "en-GB", "en-TW", "ja-JP", "ko-KR", "de-DE", "fr-FR", "za-CN", "zu-ZA", "zgh", "iv",
                 })
        {
            yield return new { culture, chinese = AppLanguages.FromDisplayCulture(CultureInfo.GetCultureInfo(culture)) == AppLanguage.TraditionalChinese };
        }
    }
}

/// <summary>寫入操作的每一種文字，兩種語言。</summary>
internal sealed class WriteTextGolden : IGolden
{
    private static readonly AppLanguage[] Languages = [AppLanguage.TraditionalChinese, AppLanguage.English];

    private static readonly string?[] Optional = [null, "", " ", "\u3000", "main", "owner:{0}"];

    private static readonly int[] StatusCodes = [0, 200, 403, 502, -1];

    public string Name => "write_text";

    public IEnumerable<object> Lines()
    {
        foreach (var language in Languages)
        {
            var lang = language.ToString();
            yield return new { lang, sending = WriteText.Sending(language), cancelling = WriteText.Cancelling(language) };
            foreach (var block in Enum.GetValues<ActionBlock>())
            {
                yield return new { lang, block = block.ToString(), text = WriteText.Block(block, language) };
            }

            foreach (var action in Enum.GetValues<WriteAction>())
            {
                yield return new { lang, menu = action.ToString(), text = WriteText.MenuLabel(action, language) };
                foreach (var branch in Optional)
                {
                    var confirm = WriteText.Confirm(action, new ConfirmTarget("octo-org/{1}", "CI 中文", 42, 2, branch), language);
                    yield return new
                    {
                        lang, confirm = action.ToString(), branch,
                        texts = new[] { confirm.Title, confirm.Target, confirm.Body, confirm.ConfirmLabel, confirm.CancelLabel }, danger = confirm.Danger,
                    };
                }
            }

            foreach (var result in Results())
            {
                var shown = WriteText.Result(result, language);
                yield return new
                {
                    lang, action = result.Action.ToString(), outcome = result.Outcome.ToString(), status = result.StatusCode, rejected = result.Rejected?.ToString(), notSent = result.NotSent?.ToString(),
                    reason = result.Block?.ToString(), message = result.ServerMessage, permissions = result.AcceptedPermissions, asDialog = shown?.AsDialog, text = shown?.Text,
                };
            }
        }
    }

    private static IEnumerable<WriteResult> Results()
    {
        foreach (var action in Enum.GetValues<WriteAction>())
        {
            yield return new WriteResult(action, WriteOutcome.Accepted, 201, WriteRejectReason.Conflict, NotSentReason.Offline, ActionBlock.TooOld, "m", "p");
            yield return new WriteResult(action, WriteOutcome.Rejected);
            yield return new WriteResult(action, WriteOutcome.NotSent);
            yield return new WriteResult(action, WriteOutcome.Uncertain);
        }

        foreach (var reason in Enum.GetValues<WriteRejectReason>())
        {
            foreach (var status in StatusCodes)
            {
                yield return new WriteResult(WriteAction.Cancel, WriteOutcome.Rejected, status, reason, ServerMessage: status == 403 ? "Not {0} allowed" : null);
            }

            foreach (var text in Optional)
            {
                yield return new WriteResult(WriteAction.RerunAll, WriteOutcome.Rejected, 403, reason, ServerMessage: text, AcceptedPermissions: text);
            }
        }

        foreach (var reason in Enum.GetValues<NotSentReason>())
        {
            yield return new WriteResult(WriteAction.Cancel, WriteOutcome.NotSent, NotSent: reason);
        }

        foreach (var block in Enum.GetValues<ActionBlock>())
        {
            yield return new WriteResult(WriteAction.Cancel, WriteOutcome.NotSent, NotSent: NotSentReason.Unavailable, Block: block);
        }

        foreach (var status in StatusCodes)
        {
            foreach (var text in Optional)
            {
                yield return new WriteResult(WriteAction.RerunAll, WriteOutcome.Uncertain, status, ServerMessage: text);
            }
        }
    }
}
