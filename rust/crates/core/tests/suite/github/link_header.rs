use iigy_core::github::link_header;

const PAGE2: &str = "https://api.github.com/user/repos?affiliation=owner,organization_member&per_page=100&page=2";

fn next(header: &str) -> Option<String> {
    link_header::next(Some(header))
}

#[test]
fn 取rel_next() {
    let header = format!(
        "<{PAGE2}>; rel=\"next\", <https://api.github.com/user/repos?affiliation=owner,organization_member&per_page=100&page=5>; rel=\"last\""
    );

    // 網址本身含逗號（affiliation=owner,organization_member），不能直接用逗號切開。
    assert_eq!(Some(PAGE2), next(&header).as_deref());
}

#[test]
fn next不在第一個也找得到() {
    let header = "<https://api.github.com/user/repos?per_page=100&page=1>; rel=\"prev\", \
         <https://api.github.com/user/repos?per_page=100&page=1>; rel=\"first\", \
         <https://api.github.com/user/repos?per_page=100&page=3>; rel=\"next\"";

    assert_eq!(Some("https://api.github.com/user/repos?per_page=100&page=3"), next(header).as_deref());
}

#[test]
fn 沒有next回null() {
    let header = "<https://api.github.com/user/repos?per_page=100&page=1>; rel=\"prev\", \
         <https://api.github.com/user/repos?per_page=100&page=1>; rel=\"first\"";

    assert_eq!(None, next(header));
}

#[test]
fn 沒有header回null() {
    for header in [None, Some(""), Some("   ")] {
        assert_eq!(None, link_header::next(header));
    }
}

#[test]
fn rel的各種寫法() {
    for header in [
        "<https://api.github.com/x?page=2>; rel=next",
        "<https://api.github.com/x?page=2>; REL=\"NEXT\"",
        "<https://api.github.com/x?page=2>;rel=\"next\"",
        "  <https://api.github.com/x?page=2> ;  rel = \"next\"  ",
        "<https://api.github.com/x?page=2>; title=\"a, b; c\"; rel=\"next\"",
        "<https://api.github.com/x?page=2>; rel=\"last next\"",
    ] {
        assert_eq!(Some("https://api.github.com/x?page=2"), next(header).as_deref(), "{header}");
    }
}

#[test]
fn 不是next的rel不算() {
    for header in
        ["<https://api.github.com/x?page=2>; rel=\"nextpage\"", "<https://api.github.com/x?page=2>; rel=\"prev\"; next"]
    {
        assert_eq!(None, next(header), "{header}");
    }
}

#[test]
fn 格式錯誤回null() {
    for header in [
        "https://api.github.com/x?page=2; rel=\"next\"",
        "<https://api.github.com/x?page=2; rel=\"next\"",
        "<>; rel=\"next\"",
        "garbage",
    ] {
        assert_eq!(None, next(header), "{header}");
    }
}

#[test]
fn 格式錯誤的項目之後仍能找到next() {
    let header = "garbage; rel=\"next\", <>; rel=\"next\", <https://api.github.com/x?page=3>; rel=\"next\"";

    assert_eq!(Some("https://api.github.com/x?page=3"), next(header).as_deref());
}

#[test]
fn 有多個next時取第一個() {
    let header = "<https://api.github.com/x?page=2>; rel=\"next\", <https://api.github.com/x?page=9>; rel=\"next\"";

    assert_eq!(Some("https://api.github.com/x?page=2"), next(header).as_deref());
}
