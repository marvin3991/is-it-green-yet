using System.Globalization;
using System.Text;
using System.Text.Json.Nodes;

namespace IsItGreenYet.EngineDiff;

/// <summary>情境裡的 JSON 怎麼讀、伺服器的內容怎麼寫成文字。Rust 版（tests/differential/json.rs）照同樣的寫法，兩邊送出的位元組才會相同。</summary>
internal static class ScenarioJson
{
    private const ulong FnvOffset = 0xcbf29ce484222325;
    private const ulong FnvPrime = 0x100000001b3;

    public static long Long(this JsonNode? node, string name, long fallback = 0) => node?[name] is { } value ? value.Whole() : fallback;

    public static bool Flag(this JsonNode? node, string name, bool fallback = false) => node?[name] is { } value ? value.GetValue<bool>() : fallback;

    public static string? Text(this JsonNode? node, string name) => node?[name]?.GetValue<string>();

    public static JsonArray List(this JsonNode? node, string name) => node?[name] as JsonArray ?? [];

    /// <summary>剖析來的數字與程式建立的數字，讀法不同。</summary>
    public static long Whole(this JsonNode node)
    {
        var value = node.AsValue();
        return value.TryGetValue<long>(out var number) ? number : value.GetValue<int>();
    }

    public static string Etag(string body)
    {
        var hash = FnvOffset;
        foreach (var part in Encoding.UTF8.GetBytes(body))
        {
            hash = (hash ^ part) * FnvPrime;
        }

        return string.Create(CultureInfo.InvariantCulture, $"W/\"{hash:x16}\"");
    }

    /// <summary>鍵依序排好、沒有空白、只跳脫必要的字元（同 serde_json）。</summary>
    public static string Canonical(JsonNode? node)
    {
        var text = new StringBuilder();
        Write(text, node);
        return text.ToString();
    }

    private static void Write(StringBuilder text, JsonNode? node)
    {
        switch (node)
        {
            case null:
                text.Append("null");
                break;
            case JsonObject value:
                text.Append('{');
                var first = true;
                foreach (var (name, item) in value.OrderBy(pair => pair.Key, StringComparer.Ordinal))
                {
                    if (!first)
                    {
                        text.Append(',');
                    }

                    first = false;
                    WriteString(text, name);
                    text.Append(':');
                    Write(text, item);
                }

                text.Append('}');
                break;
            case JsonArray items:
                text.Append('[');
                for (var index = 0; index < items.Count; index++)
                {
                    if (index > 0)
                    {
                        text.Append(',');
                    }

                    Write(text, items[index]);
                }

                text.Append(']');
                break;
            case JsonValue value when value.TryGetValue<string>(out var written):
                WriteString(text, written);
                break;
            case JsonValue value when value.TryGetValue<bool>(out var flag):
                text.Append(flag ? "true" : "false");
                break;
            default:
                text.Append(node.Whole().ToString(CultureInfo.InvariantCulture));
                break;
        }
    }

    private static void WriteString(StringBuilder text, string value)
    {
        text.Append('"');
        foreach (var letter in value)
        {
            text.Append(letter switch
            {
                '"' => "\\\"",
                '\\' => "\\\\",
                '\b' => "\\b",
                '\f' => "\\f",
                '\n' => "\\n",
                '\r' => "\\r",
                '\t' => "\\t",
                < ' ' => string.Create(CultureInfo.InvariantCulture, $"\\u{(int)letter:x4}"),
                _ => letter.ToString(),
            });
        }

        text.Append('"');
    }
}
