//! 所有控制項放在一個視窗裡（`gallery.slint`），給控制項的測試與出圖用；不會進到 exe。

slint::slint! {
    #[edition = "1.19"]
    export { EditCommand, EditMenu, Gallery, InputMethod, MenuEntry, Tips, Wheel } from "tests/support/gallery.slint";
}

impl Gallery {
    /// 用固定的內容建立；`width` × `height` 是邏輯像素。
    pub fn shown(width: f32, height: f32) -> Self {
        super::headless::install();
        let gallery = Self::new().expect("the gallery");
        gallery.set_message(
            "octo-org/sample-app · CI #128\n\n會用同一個 commit 重新執行失敗的 job。\n<b>這不是標記</b> *也不是* `程式`"
                .into(),
        );
        EditMenu::get(&gallery).on_label(|command| {
            let text = match command {
                EditCommand::Cut => "剪下",
                EditCommand::Copy => "複製",
                EditCommand::Paste => "貼上",
                _ => "",
            };
            text.into()
        });
        EditMenu::get(&gallery).on_clipboard_has_text(|| true);
        // 系統的預設：一格 3 行，一行 16。
        Wheel::get(&gallery).on_distance(|notches, _| notches * 48.0);
        super::headless::show(&gallery, width, height);
        gallery
    }

    /// 到目前為止發生的事，之後從頭記。
    pub fn take_log(&self) -> String {
        let log = self.get_log().into();
        self.set_log("".into());
        log
    }

    /// 滑鼠或焦點所在的元件要顯示的提示；還在等一秒時也有。
    pub fn tip(&self) -> String {
        Tips::get(self).get_text().into()
    }
}
