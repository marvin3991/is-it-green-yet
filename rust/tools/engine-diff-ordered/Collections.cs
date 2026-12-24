using System.Collections;

// 命名空間要是 Core 的外層：找型別時這裡比 using 進來的 System.Collections.Generic 先，原始碼不必改。
namespace IsItGreenYet.Core;

/// <summary>同 .NET 的 Dictionary，但是一律依第一次放入的順序走訪，移除之後也一樣。</summary>
internal sealed class Dictionary<TKey, TValue> : OrderedDictionary<TKey, TValue>
    where TKey : notnull
{
    public Dictionary()
    {
    }

    public Dictionary(int capacity)
        : base(capacity)
    {
    }

    public Dictionary(IEqualityComparer<TKey> comparer)
        : base(comparer)
    {
    }

    public Dictionary(IEnumerable<KeyValuePair<TKey, TValue>> items)
        : base(items)
    {
    }
}

/// <summary>同 .NET 的 HashSet，但是一律依第一次放入的順序走訪。</summary>
internal sealed class HashSet<T> : ISet<T>, IReadOnlySet<T>
    where T : notnull
{
    private readonly OrderedDictionary<T, bool> _items;

    public HashSet()
        : this([], null)
    {
    }

    public HashSet(IEqualityComparer<T>? comparer)
        : this([], comparer)
    {
    }

    public HashSet(IEnumerable<T> items, IEqualityComparer<T>? comparer = null)
    {
        _items = new OrderedDictionary<T, bool>(comparer);
        UnionWith(items);
    }

    public int Count => _items.Count;

    public bool IsReadOnly => false;

    public bool Add(T item) => _items.TryAdd(item, true);

    void ICollection<T>.Add(T item) => Add(item);

    public bool Remove(T item) => _items.Remove(item);

    public bool Contains(T item) => _items.ContainsKey(item);

    public void Clear() => _items.Clear();

    public int RemoveWhere(Predicate<T> match)
    {
        var removed = _items.Keys.Where(item => match(item)).ToList();
        removed.ForEach(item => _items.Remove(item));
        return removed.Count;
    }

    public void UnionWith(IEnumerable<T> other)
    {
        foreach (var item in other)
        {
            Add(item);
        }
    }

    public IEnumerator<T> GetEnumerator() => _items.Keys.GetEnumerator();

    IEnumerator IEnumerable.GetEnumerator() => GetEnumerator();

    public void CopyTo(T[] array, int arrayIndex) => _items.Keys.CopyTo(array, arrayIndex);

    public bool SetEquals(IEnumerable<T> other) => Same().SetEquals(other);

    public bool Overlaps(IEnumerable<T> other) => Same().Overlaps(other);

    public bool IsSubsetOf(IEnumerable<T> other) => Same().IsSubsetOf(other);

    public bool IsSupersetOf(IEnumerable<T> other) => Same().IsSupersetOf(other);

    public bool IsProperSubsetOf(IEnumerable<T> other) => Same().IsProperSubsetOf(other);

    public bool IsProperSupersetOf(IEnumerable<T> other) => Same().IsProperSupersetOf(other);

    public void ExceptWith(IEnumerable<T> other)
    {
        foreach (var item in other.ToList())
        {
            Remove(item);
        }
    }

    public void IntersectWith(IEnumerable<T> other)
    {
        var kept = new System.Collections.Generic.HashSet<T>(other, _items.Comparer);
        RemoveWhere(item => !kept.Contains(item));
    }

    public void SymmetricExceptWith(IEnumerable<T> other) => throw new NotSupportedException();

    private System.Collections.Generic.HashSet<T> Same() => new(_items.Keys, _items.Comparer);
}

/// <summary>LINQ 的同名方法交回 .NET 的集合，這裡換成上面的。</summary>
internal static class InsertionOrderExtensions
{
    public static HashSet<T> ToHashSet<T>(this IEnumerable<T> items)
        where T : notnull => new(items);

    public static HashSet<T> ToHashSet<T>(this IEnumerable<T> items, IEqualityComparer<T>? comparer)
        where T : notnull => new(items, comparer);

    public static Dictionary<TKey, T> ToDictionary<T, TKey>(this IEnumerable<T> items, Func<T, TKey> key)
        where TKey : notnull => items.ToDictionary(key, item => item);

    public static Dictionary<TKey, TValue> ToDictionary<T, TKey, TValue>(this IEnumerable<T> items, Func<T, TKey> key, Func<T, TValue> value)
        where TKey : notnull
    {
        var result = new Dictionary<TKey, TValue>();
        foreach (var item in items)
        {
            result.Add(key(item), value(item));
        }

        return result;
    }
}
