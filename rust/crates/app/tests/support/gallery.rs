//! 所有控制項放在一個視窗裡（`gallery.slint`），給控制項的測試與出圖用；不會進到 exe。

slint::slint! {
    #[edition = "1.19"]
    export { EditMenu, Gallery, InputMethod, MenuEntry, Tips } from "tests/support/gallery.slint";
}

impl Gallery {
    /// 用固定的內容建立；`width` × `height` 是邏輯像素。
    pub fn shown(width: f32, height: f32) -> Self {
        super::headless::install();
        let gallery = Self::new().expect("the gallery");
        gallery.set_message(slint::StyledText::from_plain_text(
            "octo-org/sample-app · CI #128\n\n會用同一個 commit 重新執行失敗的 job。\n<b>這不是標記</b> *也不是* `程式`",
        ));
        let menu = EditMenu::get(&gallery);
        menu.set_cut_text("剪下".into());
        menu.set_copy_text("複製".into());
        menu.set_paste_text("貼上".into());
        menu.set_select_all_text("全選".into());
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
