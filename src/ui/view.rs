//! Ekranların çizimi: solda klipler, ortada oynatıcı, sağda konuşma ve sesler; ayrı bir ayarlar sayfası.
use crate::{lang::tr, tf};
use super::*;
use crate::config::{Mode, Storage};
use gpui_kit::{
    component::{
        button::*,
        input::Input,
        kbd::Kbd,
        menu::{DropdownMenu as _, PopupMenuItem},
        progress::Progress,
        slider::Slider,
        spinner::Spinner,
        switch::Switch,
        tab::TabBar,
        tooltip::Tooltip,
    },
    prelude::FluentBuilder as _,
};
use std::{ops::Range, rc::Rc};

type Cx<'a> = Context<'a, Ui>;

pub(super) fn theme(cx: &mut App) {
    let config: ThemeConfig = toml::from_str(include_str!("theme.toml")).expect("tema dosyası bozuk");
    Theme::global_mut(cx).dark_theme = Rc::new(config);
    Theme::change(ThemeMode::Dark, None, cx);
    // Sağ üst sekmelerin yeridir.
    Theme::global_mut(cx).notification.placement = Anchor::BottomRight;
}

/// Sorgudaki kelimelerin metindeki yerleri (Türkçe harf farkına bakmadan).
fn highlights(line: &str, folded_query: &str) -> Vec<Range<usize>> {
    let mut folded = String::new();
    // Sadeleşmiş metindeki her baytın asıl harfi.
    let mut from: Vec<Range<usize>> = vec![];
    for (i, c) in line.char_indices() {
        folded += &text::fold(c.encode_utf8(&mut [0; 4]));
        from.resize(folded.len(), i..i + c.len_utf8());
    }
    let mut found: Vec<Range<usize>> = folded_query
        .split_whitespace()
        .flat_map(|w| folded.match_indices(w).map(|(i, w)| from[i].start..from[i + w.len() - 1].end).collect::<Vec<_>>())
        .collect();
    found.sort_by_key(|r| r.start);
    let mut merged: Vec<Range<usize>> = vec![];
    for r in found {
        match merged.last_mut() {
            Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
            _ => merged.push(r),
        }
    }
    merged
}

pub(super) fn marked(line: &str, folded_query: &str, t: &Theme) -> StyledText {
    let style = HighlightStyle { color: Some(t.primary_foreground), background_color: Some(t.primary), ..Default::default() };
    StyledText::new(line.to_string()).with_highlights(highlights(line, folded_query).into_iter().map(|r| (r, style)))
}

pub(super) fn megabytes(bytes: u64) -> String {
    let mb = bytes.div_ceil(1 << 20);
    if mb < 1000 { format!("{mb} MB") } else { format!("{:.1} GB", mb as f64 / 1024.).replace('.', tr(",", ".")) }
}

pub(super) fn muted(text: impl Into<SharedString>, cx: &App) -> Div {
    div().text_color(cx.theme().muted_foreground).child(text.into())
}

fn keys(shortcut: &str, cx: &App) -> Div {
    h_flex().gap_1().children(shortcut.split('+').map(|k| Kbd::label(k.to_string()).outline().text_color(cx.theme().foreground)))
}

pub(super) fn icon_button(id: &'static str, icon: impl Into<Icon>, label: &'static str, key: &'static str) -> Button {
    let tip = if key.is_empty() { label.to_string() } else { format!("{label} ({key})") };
    Button::new(id).ghost().icon(icon).accessibility_label(label).tooltip(tip)
}

pub(super) fn password_field(f: &Entity<InputState>, label: &'static str, error: Option<&'static str>, busy: bool, cx: &App) -> Div {
    v_flex()
        .w_full()
        .gap_1()
        .child(div().text_sm().child(label))
        .child(Input::new(f).mask_toggle().disabled(busy).aria_label(label))
        .when_some(error, |d, e| d.child(div().text_sm().text_color(cx.theme().red).child(e)))
}

/// Birkaç seçenekten biri.
fn pick(id: &'static str, labels: Vec<String>, selected: usize, cx: &mut Cx, set: impl Fn(&mut Ui, usize, &mut Window, &mut Cx) + 'static) -> Div {
    let bar = TabBar::new(id)
        .segmented()
        .children(labels)
        .selected_index(selected)
        .on_click(cx.listener(move |ui, i: &usize, w, cx| set(ui, *i, w, cx)));
    // Şerit, seçenekleri kadar yer tutsun.
    h_flex().child(bar.flex_none())
}

/// Ortalanmış durum mesajı: başlık, açıklama, yapılacak iş.
pub(super) fn message(title: impl Into<SharedString>, body: impl Into<SharedString>, cx: &App) -> Div {
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_3()
        .p_6()
        .text_center()
        .child(div().text_lg().font_weight(FontWeight::MEDIUM).child(title.into()))
        .child(muted(body, cx).max_w(px(420.)))
}

impl Ui {
    fn title_bar(&self, cx: &mut Cx) -> impl IntoElement + use<> {
        let t = cx.theme();
        let dot = if self.running { t.red } else { t.muted_foreground };
        let saving = self.saving.is_some();
        // Kısayol yanda tuş olarak duruyor.
        let status = self.status.strip_suffix(&tf!(" Kaydet: {}", " Save: {}", self.cfg.hotkey)).unwrap_or(&self.status).to_string();
        TitleBar::new().h(px(48.)).child(
            h_flex()
                .w_full()
                .pr_3()
                .gap_3()
                .child(div().flex_none().size(px(10.)).rounded_full().bg(dot))
                .child(div().flex_1().min_w_0().truncate().text_sm().child(status))
                .when(self.running, |d| d.child(keys(&self.cfg.hotkey, cx)))
                // Başlık çubuğu sürükleme alanıdır: Windows orada farenin bırakılışını yutar, düğmelere tıklanamaz.
                // `occlude` düğmelerin yerini o alandan çıkarır.
                .child(
                    h_flex()
                        .flex_none()
                        .gap_3()
                        .occlude()
                        .child(
                            Button::new("save-now")
                                .primary()
                                .loading(saving)
                                .label(match (self.running, saving) {
                                    (false, _) => tr("Kaydı başlat", "Start recording").to_string(),
                                    (_, true) => tr("Kaydediliyor", "Saving").into(),
                                    _ => tf!("Son {} dakikayı kaydet", "Save last {} min", self.cfg.minutes),
                                })
                                .on_click(cx.listener(|ui, _, w, cx| {
                                    if ui.saving.is_none() {
                                        ui.save_now(w, cx)
                                    }
                                })),
                        )
                        .child(
                            icon_button("settings", IconName::Settings, tr("Ayarları aç", "Open settings"), "")
                                .toggled(self.settings.is_some())
                                .on_click(cx.listener(|ui, _, w, cx| if ui.settings.is_some() { ui.close_settings(w, cx) } else { ui.open_settings(w, cx) })),
                        ),
                ),
        )
    }

    // --- Klip listesi ---

    fn sidebar(&self, width: Pixels, cx: &mut Cx) -> impl IntoElement + use<> {
        let t = cx.theme().clone();
        let q = text::fold(self.query.read(cx).value().trim());
        let now = DateTime::now_local().ok();
        let mut rows: Vec<AnyElement> = vec![];
        let mut last_day = String::new();
        let mut hits = 0;
        for (i, c) in self.clips.iter().enumerate() {
            let lines: Vec<&Line> = match &c.lines {
                Some(l) if !q.is_empty() => l.iter().filter(|l| text::matches(&l.text, &q)).collect(),
                _ => vec![],
            };
            let named = c.name.as_ref().is_some_and(|n| text::matches(n, &q));
            if !q.is_empty() && lines.is_empty() && !named {
                continue;
            }
            hits += lines.len();
            if let Some(d) = local(c.modified).zip(now.as_ref()).map(|(t, now)| day(&t, now)).filter(|d| *d != last_day) {
                rows.push(muted(d.clone(), cx).px_2().pt_3().pb_1().text_sm().into_any_element());
                last_day = d;
            }
            rows.push(self.clip_row(i, c, cx));
            for (j, l) in lines.iter().enumerate().take(20) {
                let (path, ms) = (c.path.clone(), l.ms);
                rows.push(
                    h_flex()
                        .id(SharedString::from(format!("hit-{i}-{j}")))
                        .tab_index(0)
                        .focus_visible(|d| d.border_color(t.ring))
                        .border_1()
                        .border_color(t.transparent)
                        .items_start()
                        .gap_2()
                        .px_2()
                        .py_1()
                        .rounded(t.radius)
                        .cursor_pointer()
                        .hover(|d| d.bg(t.list_hover))
                        .text_sm()
                        .child(div().flex_none().text_color(t.link).child(text::stamp(ms)))
                        .child(div().flex_1().min_w_0().child(marked(&l.text, &q, &t)))
                        .on_click(cx.listener(move |ui, _, w, cx| {
                            ui.panel = Panel::Speech;
                            ui.panel_open = true;
                            ui.open_clip(path.clone(), Some(ms), w, cx)
                        }))
                        .into_any_element(),
                );
            }
            if lines.len() > 20 {
                rows.push(muted(tf!("{} sonuç daha var, aramayı daralt.", "More results: {}. Narrow your search.", lines.len() - 20), cx).px_2().py_1().text_sm().into_any_element());
            }
        }
        let empty = rows.is_empty();
        let untold = self.clips.iter().filter(|c| c.lines.is_none()).count();
        let body = if empty && !q.is_empty() {
            let why = if untold > 0 { tf!("{untold} klip henüz yazıya dökülmediği için aranamadı.", "Clips not searched because they have no transcript yet: {untold}.") } else { tr("Daha kısa ya da başka bir kelime dene.", "Try a shorter or different word.").into() };
            v_flex()
                .p_4()
                .gap_3()
                .items_start()
                .child(div().child(tr("Hiçbir klipte geçmiyor", "Not found in any clip")))
                .child(muted(why, cx).text_sm())
                .child(Button::new("clear-search").label(tr("Aramayı temizle", "Clear search")).on_click(cx.listener(|ui, _, w, cx| {
                    ui.query.update(cx, |q, cx| q.set_value("", w, cx));
                    cx.notify();
                })))
                .into_any_element()
        } else if empty {
            muted(tr("Kaydettiğin klipler burada sıralanır.", "Clips you save are listed here."), cx).p_4().text_sm().into_any_element()
        } else {
            v_flex()
                .id("clips")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px_2()
                .pb_3()
                .gap_1()
                .when(hits > 0, |d| d.child(muted(tf!("{hits} yerde geçiyor", "Matches: {hits}"), cx).px_2().text_sm()))
                .children(rows)
                .into_any_element()
        };
        v_flex()
            .w(width)
            .flex_none()
            .h_full()
            .border_r_1()
            .border_color(t.border)
            .bg(t.sidebar)
            .child(
                v_flex().p_3().gap_2().child(div().text_sm().child(tr("Konuşmalarda ara", "Search speech"))).child(
                    Input::new(&self.query).cleanable(true).aria_label(tr("Konuşmalarda ara", "Search speech")).prefix(Icon::new(IconName::Search).small()),
                ),
            )
            .child(body)
    }

    fn stt_text(&self, percent: Option<u8>, doing: &str) -> String {
        match percent {
            // İlk parça bitene kadar yüzde bilinmez.
            Some(0) => doing.into(),
            Some(p) => tf!("{doing}, %{p}", "{doing}, {p}%"),
            None if self.stt.is_some() => tr("Sırada bekliyor", "Waiting in line").into(),
            None => tr("Başlıyor", "Starting").into(),
        }
    }

    fn clip_row(&self, i: usize, c: &Clip, cx: &mut Cx) -> AnyElement {
        let t = cx.theme().clone();
        let active = self.selected() == Some(&c.path);
        let cover = self.covers.get(&c.path);
        let title = match &c.name {
            Some(n) => n.clone(),
            None => local(c.modified).map(|t| clock(&t)).unwrap_or_else(|| self.title(c)),
        };
        let stt = self.stt_of(&c.path);
        let note = match &c.lines {
            _ if stt.is_some() => self.stt_text(stt.flatten(), tr("Yazıya dökülüyor", "Transcribing")),
            _ if cover.is_some_and(|c| c.ms.is_none()) => tr("Açılamıyor", "Cannot open").into(),
            Some(l) if !l.is_empty() => tr("Metni var", "Has transcript").into(),
            Some(_) => tr("Konuşma yok", "No speech").into(),
            None => tr("Metni yok", "No transcript").into(),
        };
        let length = cover.and_then(|c| c.ms).map(text::stamp);
        let label = format!("{}, {}", self.title(c), length.clone().unwrap_or_default());
        let thumb = div()
            .relative()
            .flex_none()
            .w(px(96.))
            .h(px(54.))
            .rounded(px(4.))
            .overflow_hidden()
            .bg(gpui_kit::black())
            .child(match cover {
                Some(Cover { image: Some(i), .. }) => {
                    img(ImageSource::Render(i.clone())).absolute().inset_0().size_full().object_fit(ObjectFit::Contain).into_any_element()
                }
                // Resmi olmayan: sadece ses, bozuk ya da henüz hazırlanmamış klip.
                Some(Cover { ms, .. }) => {
                    let icon = if ms.is_some() { assets::IconName::AudioLines } else { assets::IconName::TriangleAlert };
                    h_flex().size_full().justify_center().text_color(t.muted_foreground).child(Icon::new(icon)).into_any_element()
                }
                None => div().size_full().bg(t.skeleton).into_any_element(),
            })
            .when_some(length, |d, l| {
                d.child(div().absolute().right_1().bottom_1().px_1().rounded(px(3.)).bg(gpui_kit::black().opacity(0.8)).text_xs().child(l))
            });
        let path = c.path.clone();
        h_flex()
            .id(("clip", i))
            .role(Role::Button)
            .aria_label(label)
            .tab_index(0)
            .focus_visible(|d| d.border_color(t.ring))
            .border_1()
            .border_color(if active { t.input } else { t.transparent })
            .p_2()
            .gap_3()
            .rounded(t.radius)
            .cursor_pointer()
            .when(active, |d| d.bg(t.accent))
            .when(!active, |d| d.hover(|d| d.bg(t.list_hover)))
            .child(thumb)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(title))
                    .child(muted(note, cx).truncate().text_sm())
                    .child(muted(megabytes(c.size), cx).text_xs()),
            )
            .on_click(cx.listener(move |ui, _, w, cx| ui.open_clip(path.clone(), None, w, cx)))
            .into_any_element()
    }

    pub(super) fn selected(&self) -> Option<&PathBuf> {
        self.opening.as_ref().or(self.open.as_ref().map(|o| &o.path)).or(self.broken.as_ref().map(|b| &b.0))
    }

    // --- Oynatıcı ---

    fn main_view(&self, wide: bool, cx: &mut Cx) -> AnyElement {
        let Some(o) = &self.open else { return self.no_clip(cx) };
        let screen = self.screen(o, cx);
        let transport = self.transport(o, cx);
        if self.cinema {
            return v_flex().size_full().child(screen).child(transport).into_any_element();
        }
        let t = cx.theme().clone();
        let left = v_flex().flex_1().min_w_0().min_h_0().h_full().child(self.header(cx)).child(screen).child(transport);
        let panel = self.panel_open.then(|| self.panel_view(o, cx));
        if wide {
            h_flex()
                .size_full()
                .items_start()
                .child(left)
                .children(panel.map(|p| p.w(px(376.)).h_full().border_l_1().border_color(t.border)))
                .into_any_element()
        } else {
            v_flex().size_full().child(left.h_auto()).children(panel.map(|p| p.w_full().h(px(236.)).border_t_1().border_color(t.border))).into_any_element()
        }
    }

    fn no_clip(&self, cx: &mut Cx) -> AnyElement {
        if self.opening.is_some() {
            return h_flex().size_full().justify_center().gap_3().child(Spinner::new()).child(muted(tr("Klip açılıyor", "Opening clip"), cx)).into_any_element();
        }
        if let Some((path, why)) = &self.broken {
            let (path, why) = (path.clone(), why.clone());
            return message(tr("Klip açılamadı", "Could not open the clip"), tr("Dosya bozuk ya da yarım kalmış olabilir.", "The file may be damaged or incomplete."), cx)
                .child(
                    h_flex()
                        .gap_2()
                        .child(Button::new("retry").primary().label(tr("Yeniden dene", "Try again")).on_click(cx.listener(move |ui, _, w, cx| ui.open_clip(path.clone(), None, w, cx))))
                        .child(Button::new("copy-error").label(tr("Hata ayrıntısını kopyala", "Copy error details")).on_click(cx.listener(move |_, _, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(why.clone())))))
                        .child(Button::new("delete-broken").ghost().label(tr("Klibi sil", "Delete clip")).on_click(cx.listener(|ui, _, w, cx| ui.ask_delete(w, cx)))),
                )
                .into_any_element();
        }
        if !self.clips.is_empty() {
            return message(tr("Bir klip seç", "Choose a clip"), tr("Soldaki listeden seçtiğin klip burada oynar.", "The clip you pick on the left plays here."), cx).into_any_element();
        }
        if !self.running {
            return message(tr("Kayıt kapalı", "Not recording"), tr("Başlatınca son dakikalar sürekli hazır tutulur, istediğin an kaydedersin.", "Once started, the last minutes are always ready and you can save them any time."), cx)
                .child(Button::new("start").primary().label(tr("Kaydı başlat", "Start recording")).on_click(cx.listener(|ui, _, w, cx| ui.save_now(w, cx))))
                .into_any_element();
        }
        message(tr("İlk klibini kaydet", "Save your first clip"), tf!("Oyundayken ya da masaüstünde bu tuşlara bas, son {} dakika buraya düşer.", "Press these keys in a game or on the desktop. The last {} min land here.", self.cfg.minutes), cx)
            .child(keys(&self.cfg.hotkey, cx))
            .into_any_element()
    }

    fn header(&self, cx: &mut Cx) -> impl IntoElement + use<> {
        let t = cx.theme().clone();
        let row = h_flex().flex_none().h(px(56.)).px_4().gap_2().border_b_1().border_color(t.border);
        let Some(c) = self.current() else { return row };
        if let Some(input) = &self.renaming {
            return row
                .on_key_down(cx.listener(|ui, e: &KeyDownEvent, w, cx| {
                    if e.keystroke.key == "escape" {
                        ui.cancel_rename(w, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(div().flex_1().min_w_0().child(Input::new(input).aria_label(tr("Klibin adı", "Clip name"))))
                .child(Button::new("rename-ok").primary().label(tr("Adı kaydet", "Save name")).on_click(cx.listener(|ui, _, w, cx| ui.finish_rename(w, cx))))
                .child(Button::new("rename-no").ghost().label(tr("Vazgeç", "Cancel")).on_click(cx.listener(|ui, _, w, cx| ui.cancel_rename(w, cx))));
        }
        let me = cx.entity();
        let export: AnyElement = match &self.export {
            Some(e) => {
                let p = e.progress.load(Ordering::Relaxed) as f32 / 10.;
                h_flex()
                    .gap_3()
                    .child(div().text_sm().child(tf!("MP4 hazırlanıyor, %{p:.0}", "Preparing MP4, {p:.0}%")))
                    .child(div().w(px(80.)).child(Progress::new("export").value(p).accessibility_label(tr("MP4 ilerlemesi", "MP4 progress"))))
                    .child(Button::new("cancel").label(tr("Durdur", "Stop")).on_click(cx.listener(|ui, _, _, _| {
                        if let Some(e) = &ui.export {
                            e.cancel.store(true, Ordering::Relaxed);
                        }
                    })))
                    .into_any_element()
            }
            None => Button::new("export")
                .icon(assets::IconName::Download)
                .label(tr("MP4 olarak kaydet", "Save as MP4"))
                .tooltip(tr("Açık kanallar, ayarladığın sesle kaydedilir", "Tracks that are on are saved at the volume you set"))
                .on_click(cx.listener(|ui, _, w, cx| ui.start_export(w, cx)))
                .into_any_element(),
        };
        row.child(div().flex_1().min_w_0().truncate().text_lg().font_weight(FontWeight::MEDIUM).child(self.title(c)))
            .child(export)
            .child(
                icon_button("panel", assets::IconName::PanelRight, if self.panel_open { tr("Yan paneli gizle", "Hide side panel") } else { tr("Yan paneli göster", "Show side panel") }, "")
                    .toggled(self.panel_open)
                    .on_click(cx.listener(|ui, _, _, cx| {
                        ui.panel_open = !ui.panel_open;
                        cx.notify();
                    })),
            )
            .child(icon_button("more", IconName::Ellipsis, tr("Diğer işlemler", "More actions"), "").dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                let act = |f: fn(&mut Ui, &mut Window, &mut Cx)| {
                    let me = me.clone();
                    move |_: &ClickEvent, w: &mut Window, cx: &mut App| me.update(cx, |ui, cx| f(ui, w, cx))
                };
                menu.item(PopupMenuItem::new(tr("Yeniden adlandır (F2)", "Rename (F2)")).icon(assets::IconName::Pencil).on_click(act(|ui, w, cx| ui.start_rename(w, cx))))
                    .item(PopupMenuItem::new(tr("Klasörde göster", "Show in folder")).icon(IconName::FolderOpen).on_click(act(|ui, _, cx| {
                        if let Some(o) = &ui.open {
                            cx.reveal_path(&o.path);
                        }
                    })))
                    .separator()
                    .item(PopupMenuItem::new(tr("Klibi sil (Delete)", "Delete clip (Delete)")).icon(assets::IconName::Trash).danger().on_click(act(|ui, w, cx| ui.ask_delete(w, cx))))
            }))
    }

    fn screen(&self, o: &Open, cx: &mut Cx) -> impl IntoElement + use<> {
        let t = cx.theme().clone();
        div()
            .id("screen")
            .relative()
            .overflow_hidden()
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(gpui_kit::black())
            .on_click(cx.listener(|ui, e: &ClickEvent, w, cx| {
                ui.focus.focus(w, cx);
                // Çift tıklamanın ilk tıkı oynatmayı zaten çevirdi; ikincisi geri alır.
                ui.toggle_play(cx);
                if e.click_count() == 2 {
                    ui.set_cinema(!ui.cinema, w, cx);
                }
            }))
            .child(match (&o.image, o.player.info.video) {
                (Some(i), _) => img(ImageSource::Render(i.clone())).absolute().inset_0().size_full().object_fit(ObjectFit::Contain).into_any_element(),
                (None, None) => v_flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .text_color(t.muted_foreground)
                    .child(Icon::new(assets::IconName::AudioLines).large())
                    .child(tr("Bu klipte sadece ses var", "This clip has only audio"))
                    .into_any_element(),
                _ => div().into_any_element(),
            })
    }

    fn transport(&self, o: &Open, cx: &mut Cx) -> impl IntoElement + use<> {
        let t = cx.theme().clone();
        let shown = (o.timeline.read(cx).value().end().max(0.) * 1000.) as u64;
        let (icon, label) = if o.player.playing { (IconName::Pause, tr("Duraklat", "Pause")) } else { (IconName::Play, tr("Oynat", "Play")) };
        let (full, full_label) = if self.cinema { (IconName::Minimize, tr("Tam ekrandan çık", "Exit full screen")) } else { (IconName::Maximize, tr("Tam ekran izle", "Full screen")) };
        v_flex()
            .flex_none()
            .w_full()
            .px_4()
            .pt_2()
            .pb_3()
            .gap_1()
            .bg(t.sidebar)
            .border_t_1()
            .border_color(t.border)
            .child(Slider::new(&o.timeline).accessibility_label(tr("Konum", "Position")))
            .child(
                h_flex()
                    .gap_1()
                    .child(icon_button("back", assets::IconName::Rewind, tr("5 saniye geri git", "Back 5 seconds"), tr("Sol ok", "Left arrow")).on_click(cx.listener(|ui, _, _, cx| ui.skip(-5., cx))))
                    .child(icon_button("play", icon, label, tr("Boşluk", "Space")).large().on_click(cx.listener(|ui, _, _, cx| ui.toggle_play(cx))))
                    .child(icon_button("forward", assets::IconName::FastForward, tr("5 saniye ileri git", "Forward 5 seconds"), tr("Sağ ok", "Right arrow")).on_click(cx.listener(|ui, _, _, cx| ui.skip(5., cx))))
                    .child(div().pl_2().text_sm().child(text::stamp(shown)))
                    .child(muted(format!("/ {}", text::stamp(o.player.info.duration.mseconds())), cx).text_sm())
                    .child(div().flex_1())
                    .child(
                        icon_button("cinema", full, full_label, "F")
                            .on_click(cx.listener(|ui, _, w, cx| ui.set_cinema(!ui.cinema, w, cx))),
                    ),
            )
    }

    // --- Konuşma ve sesler ---

    fn panel_view(&self, o: &Open, cx: &mut Cx) -> Div {
        let on = o.mix.iter().filter(|m| m.on).count();
        let tabs = pick("panel-tabs", vec![tr("Konuşma", "Speech").into(), tf!("Sesler ({on} açık)", "Audio ({on} on)")], self.panel as usize, cx, |ui, i, _, cx| {
            ui.panel = if i == 0 { Panel::Speech } else { Panel::Sound };
            cx.notify();
        });
        v_flex().flex_none().bg(cx.theme().sidebar).child(div().p_3().child(tabs)).child(match self.panel {
            Panel::Speech => self.speech_view(o, cx).into_any_element(),
            Panel::Sound => self.sound_view(o, cx).into_any_element(),
        })
    }

    fn sound_view(&self, o: &Open, cx: &mut Cx) -> impl IntoElement + use<> {
        let names = &o.player.info.tracks;
        let normal = clip::default_mix(names);
        let group = |keep: &dyn Fn(usize) -> bool| (0..names.len()).filter(|&i| keep(i)).collect::<Vec<_>>();
        // Varsayılanı kapalı olanlar başka bir kanalın kopyasıdır.
        let outs = group(&|i| normal[i].on && !is_mic(&names[i]));
        let mics = group(&|i| normal[i].on && is_mic(&names[i]));
        let copies = group(&|i| !normal[i].on);
        let mut body = v_flex().id("tracks").flex_1().min_h_0().overflow_y_scroll().px_3().pb_3().gap_1();
        for (title, rows) in [(tr("Bilgisayardan çıkanlar", "Computer audio"), outs), (tr("Mikrofonlar", "Microphones"), mics)] {
            if !rows.is_empty() {
                body = body.child(muted(title, cx).pt_2().text_sm()).children(rows.into_iter().map(|i| self.track_row(o, i, cx)).collect::<Vec<_>>());
            }
        }
        if !copies.is_empty() {
            let open = self.show_copies;
            let live = copies.iter().filter(|&&i| o.mix[i].on).count();
            let label = if live > 0 { tf!("Diğer kanallar ({}, {live} açık)", "Other tracks ({}, {live} on)", copies.len()) } else { tf!("Diğer kanallar ({})", "Other tracks ({})", copies.len()) };
            body = body.child(
                h_flex().pt_2().child(
                    Button::new("copies")
                        .ghost()
                        .icon(if open { IconName::ChevronDown } else { IconName::ChevronRight })
                        .label(label)
                        .on_click(cx.listener(|ui, _, _, cx| {
                            ui.show_copies = !ui.show_copies;
                            cx.notify();
                        })),
                ),
            );
            if open {
                body = body
                    .child(muted(tr("Çoğu, yukarıdaki seslerin kopyasıdır. Açarsan aynı ses üst üste binebilir.", "Most of these copy the audio above. Turning them on may double the same sound."), cx).text_sm())
                    .children(copies.into_iter().map(|i| self.track_row(o, i, cx)).collect::<Vec<_>>());
            }
        }
        let foot = div().p_3().border_t_1().border_color(cx.theme().border).child(
            Switch::new("separate").checked(self.separate).label(tr("MP4'te kanallar ayrı ayrı kalsın", "Keep tracks separate in the MP4")).on_change(cx.listener(|ui, on: &bool, _, cx| {
                ui.separate = *on;
                cx.notify();
            })),
        );
        v_flex().flex_1().min_h_0().child(body).child(foot)
    }

    fn track_row(&self, o: &Open, i: usize, cx: &mut Cx) -> AnyElement {
        let name = &o.player.info.tracks[i];
        let (short, device) = track_name(name);
        let m = o.mix[i];
        let icon = if is_mic(name) { assets::IconName::Mic } else { assets::IconName::Volume2 };
        let full = SharedString::from(name.clone());
        h_flex()
            .flex_none()
            .py_1()
            .gap_3()
            .child(Switch::new(("on", i)).checked(m.on).accessibility_label(name.clone()).on_change(cx.listener(move |ui, on: &bool, w, cx| {
                let on = *on;
                ui.change_mix(i, |m| m.on = on, true, w, cx)
            })))
            .child(
                h_flex()
                    .id(("track-name", i))
                    .tooltip(move |w, cx| Tooltip::new(full.clone()).build(w, cx))
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .when(!m.on, |d| d.text_color(cx.theme().muted_foreground))
                    .child(Icon::new(icon).small())
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().text_sm().child(short.to_string()))
                            .when(!device.is_empty(), |d| d.child(muted(device.to_string(), cx).truncate().text_xs())),
                    ),
            )
            .child(div().w(px(84.)).flex_none().child(Slider::new(&o.volumes[i]).disabled(!m.on).accessibility_label(tf!("{name} ses düzeyi", "{name} volume"))))
            .child(div().w(px(40.)).flex_none().text_right().text_xs().child(if m.on { tf!("%{:.0}", "{:.0}%", m.volume * 100.) } else { tr("Kapalı", "Off").into() }))
            .into_any_element()
    }

    fn speech_view(&self, o: &Open, cx: &mut Cx) -> AnyElement {
        let t = cx.theme().clone();
        let lines = self.current().and_then(|c| c.lines.as_ref());
        let wait = |text: &'static str, cx: &Cx| {
            v_flex()
                .p_4()
                .gap_2()
                .child(h_flex().gap_2().child(Spinner::new().small()).child(text))
                .child(muted(tr("Bu sırada izlemeye devam edebilirsin.", "You can keep watching meanwhile."), cx).text_sm())
                .into_any_element()
        };
        if let Some(percent) = self.stt_of(&o.path) {
            let stopping = self.stopping.as_ref() == Some(&o.path);
            let title = self.stt_text(percent, tr("Konuşma yazıya dökülüyor", "Transcribing speech"));
            let path = o.path.clone();
            return v_flex()
                .p_4()
                .gap_3()
                .child(title)
                // Yüzde gelene kadar model yükleniyordur.
                .child(Progress::new("stt").value(percent.unwrap_or(0) as f32).loading(percent.unwrap_or(0) == 0).accessibility_label(tr("Yazıya dökme ilerlemesi", "Transcription progress")))
                .child(muted(tr("Bu sırada izlemeye devam edebilirsin.", "You can keep watching meanwhile."), cx).text_sm())
                .child(h_flex().child(
                    Button::new("stop-stt")
                        .label(if stopping { tr("Durduruluyor", "Stopping") } else { tr("Durdur", "Stop") })
                        .disabled(stopping)
                        .on_click(cx.listener(move |ui, _, w, cx| ui.stop_transcribe(path.clone(), w, cx))),
                ))
                .into_any_element();
        }
        if self.installing {
            return wait(tr("Yazıya dökme modeli indiriliyor (574 MB)", "Downloading the speech model (574 MB)"), cx);
        }
        if let Some(lines) = lines.filter(|l| !l.is_empty()) {
            let q = text::fold(self.query.read(cx).value().trim());
            // Tek kanaldan konuşma varsa adını her satırda yinelemek gürültüdür.
            let many = lines.iter().any(|l| l.track != lines[0].track);
            let rows: Vec<_> = lines
                .iter()
                .enumerate()
                .map(|(i, l)| {
                    let (ms, now) = (l.ms, o.line == Some(i));
                    let who = (many && (i == 0 || lines[i - 1].track != l.track)).then(|| track_name(&l.track).0.to_string());
                    h_flex()
                        .id(("line", i))
                        .flex_none()
                        .tab_index(0)
                        .focus_visible(|d| d.border_color(t.ring))
                        .border_1()
                        .border_color(t.transparent)
                        .items_start()
                        .gap_3()
                        .px_2()
                        .py_1()
                        .rounded(t.radius)
                        .cursor_pointer()
                        .when(now, |d| d.bg(t.accent).border_color(t.input))
                        .when(!now, |d| d.hover(|d| d.bg(t.list_hover)))
                        .child(div().flex_none().w(px(44.)).pt(px(2.)).text_sm().text_color(t.link).child(text::stamp(ms)))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .when_some(who, |d, w| d.child(muted(w, cx).text_xs()))
                                .child(marked(&l.text, &q, &t)),
                        )
                        .on_click(cx.listener(move |ui, _, _, cx| {
                            if let Some(o) = &ui.open {
                                o.player.seek(ClockTime::from_mseconds(ms));
                                cx.notify();
                            }
                        }))
                })
                .collect();
            return v_flex().id("lines").track_scroll(&o.lines_scroll).flex_1().min_h_0().overflow_y_scroll().px_2().pb_3().children(rows).into_any_element();
        }
        if lines.is_none() && self.stt.is_some() {
            return wait(tr("Bir klip yazıya dökülüyor", "Transcribing a clip"), cx);
        }
        let path = o.path.clone();
        let again = |label: &'static str, cx: &mut Cx| {
            Button::new("transcribe").label(label).on_click(cx.listener(move |ui, _, w, cx| ui.start_transcribe(path.clone(), w, cx)))
        };
        let failed = text::failure(&self.cfg, &o.path);
        let (title, why, button) = if !text::ready(&self.cfg) {
            let b = Button::new("install").label(tr("Modeli indir (574 MB)", "Download model (574 MB)")).on_click(cx.listener(|ui, _, w, cx| ui.start_install(w, cx)));
            (tr("Konuşmaları aranabilir yap", "Make speech searchable"), tr("Bunun için bir kez model indirilir. Yazıya dökme bu bilgisayarda yapılır, ses dışarı gitmez.", "This needs a one-time model download. Transcription runs on this computer and audio never leaves it.").to_string(), b)
        } else if lines.is_some() {
            (tr("Konuşma bulunamadı", "No speech found"), tr("Yalnızca açık kanallar dinlenir. Eksik bir ses varsa Sesler sekmesinden açıp yeniden dene.", "Only tracks that are on are used. If something is missing, turn it on in the Audio tab and try again.").into(), again(tr("Yeniden yazıya dök", "Transcribe again"), cx))
        } else if let Some(why) = failed {
            (tr("Yazıya dökülemedi", "Could not transcribe"), why, again(tr("Yeniden dene", "Try again"), cx))
        } else {
            (tr("Bu klibin metni yok", "This clip has no transcript"), tr("Yazıya dökünce içinde arama yapabilir, satıra tıklayıp o ana atlayabilirsin.", "Transcribe it to search inside and click a line to jump to that moment.").into(), again(tr("Yazıya dök", "Transcribe"), cx))
        };
        v_flex().p_4().gap_3().items_start().child(title).child(muted(why, cx).text_sm()).child(button).into_any_element()
    }

    // --- Ayarlar ---

    fn hotkey_control(&self, s: &Settings, which: Hotkey, cx: &mut Cx) -> AnyElement {
        let t = cx.theme().clone();
        let (value, id) = if which == Hotkey::Save { (&s.draft.hotkey, "hotkey") } else { (&s.draft.pano.hotkey, "pano-hotkey") };
        let waiting = s.capturing == Some(which);
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .id(id)
                    .track_focus(&s.hotkey_focus[which as usize])
                    .on_key_down(cx.listener(|ui, e: &KeyDownEvent, w, cx| {
                        if ui.settings.as_ref().is_some_and(|s| s.capturing.is_some()) {
                            ui.capture_hotkey(&e.keystroke, w, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .gap_3()
                    .child(if waiting { div().text_color(t.link).child(tr("Yeni tuşlara bas, vazgeçmek için Esc", "Press the new keys, Esc to cancel")) } else { keys(value, cx) })
                    .when(!waiting, |d| {
                        d.child(Button::new(("capture", which as usize)).label(tr("Kısayolu değiştir", "Change shortcut")).on_click(cx.listener(move |ui, _, w, cx| {
                            if let Some(s) = &mut ui.settings {
                                (s.capturing, s.hotkey_error) = (Some(which), None);
                                s.hotkey_focus[which as usize].focus(w, cx);
                                cx.notify();
                            }
                        })))
                    }),
            )
            .when_some(s.hotkey_error.filter(|(w, _)| *w == which), |d, (_, e)| d.child(div().text_sm().text_color(t.red).child(e)))
            .into_any_element()
    }

    fn log_view(&self, s: &Settings, cx: &mut Cx) -> Div {
        const SHOWN: usize = 300;
        let t = cx.theme().clone();
        let entries: Vec<_> = s.log.iter().filter(|e| e.error || !s.errors_only).take(SHOWN).cloned().collect();
        let filter = pick("log-filter", vec![tr("Hepsi", "All").into(), tr("Hatalar", "Errors").into()], s.errors_only as usize, cx, |ui, i, _, cx| {
            if let Some(s) = &mut ui.settings {
                s.errors_only = i == 1;
                cx.notify();
            }
        });
        // Dosyadaki gibi, en eski başta.
        let copy: String = entries.iter().rev().map(journal::Entry::line).collect();
        let path = journal::path(&self.cfg.base);
        let rows: Vec<_> = entries
            .iter()
            .enumerate()
            .map(|(i, e)| {
                h_flex()
                    .items_start()
                    .gap_3()
                    .px_4()
                    .py_2()
                    .text_sm()
                    .when(i > 0, |d| d.border_t_1().border_color(t.border))
                    .child(muted(e.time.clone(), cx).flex_none().w(px(140.)))
                    .child(muted(e.who.clone(), cx).flex_none().w(px(100.)))
                    .child(div().flex_1().min_w_0().when(e.error, |d| d.text_color(t.red)).child(if e.error { tf!("Hata: {}", "Error: {}", e.text) } else { e.text.clone() }))
            })
            .collect();
        let empty = rows.is_empty();
        v_flex()
            .gap_3()
            .child(
                v_flex().gap_1().child(div().text_lg().font_weight(FontWeight::MEDIUM).child(tr("Uygulama günlüğü", "App log"))).child(
                    muted(tr("Kayıt, pano ve yazıya dökmede olanlar, en yenisi üstte. Kopyaladıkların ve şifren buraya yazılmaz.", "Recording, clipboard and transcription events, newest first. Your copies and password are never written here."), cx).text_sm(),
                ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(filter)
                    .child(div().flex_1())
                    .child(Button::new("copy-log").label(tr("Günlüğü kopyala", "Copy log")).disabled(empty).on_click(cx.listener(move |ui, _, w, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                        ui.tell(Notification::success(tr("Günlük kopyalandı", "Log copied")), w, cx);
                    })))
                    .child(Button::new("show-log").label(tr("Klasörde göster", "Show in folder")).on_click(move |_, _, cx| cx.reveal_path(&path))),
            )
            .child(v_flex().rounded(t.radius_lg).border_1().border_color(t.border).bg(t.sidebar).children(rows).when(empty, |d| {
                d.child(muted(if s.errors_only { tr("Hata yok", "No errors") } else { tr("Günlük henüz boş", "The log is empty") }, cx).p_4())
            }))
    }

    fn settings_view(&self, s: &Settings, cx: &mut Cx) -> impl IntoElement + use<> {
        let t = cx.theme().clone();
        let d = &s.draft;
        let muted_color = t.muted_foreground;
        let row = move |label: &str, hint: String, control: AnyElement| {
            h_flex()
                .gap_6()
                .p_4()
                .items_start()
                .child(
                    v_flex()
                        .w(px(250.))
                        .flex_none()
                        .gap_1()
                        .child(label.to_string())
                        .when(!hint.is_empty(), |d| d.child(div().text_sm().text_color(muted_color).child(hint))),
                )
                .child(div().flex_1().min_w_0().child(control))
        };
        let section = |title: &'static str, rows: Vec<Div>| {
            let n = rows.len();
            v_flex().gap_2().child(div().text_lg().font_weight(FontWeight::MEDIUM).child(title)).child(
                v_flex().rounded(t.radius_lg).border_1().border_color(t.border).bg(t.sidebar).children(
                    rows.into_iter().enumerate().map(|(i, r)| r.when(i + 1 < n, |r| r.border_b_1().border_color(t.border))).collect::<Vec<_>>(),
                ),
            )
        };
        let audio_only = d.mode == Mode::Audio;
        let ram = d.storage == Storage::Ram;

        let mode = pick("mode", vec![tr("Ekran ve sesler", "Screen and audio").into(), tr("Sadece sesler", "Audio only").into()], audio_only as usize, cx, |ui, i, _, cx| {
            ui.draft(cx, |c| c.mode = if i == 0 { Mode::Screen } else { Mode::Audio })
        });
        const MINUTES: [u64; 5] = [1, 3, 5, 10, 20];
        let minutes = s.minutes(cx);
        let chosen = MINUTES.iter().position(|m| Some(*m) == minutes).unwrap_or(usize::MAX);
        let presets = pick("minutes", MINUTES.iter().map(|m| m.to_string()).collect(), chosen, cx, |ui, i, w, cx| {
            if let Some(s) = &mut ui.settings {
                s.minutes_error = false;
                s.minutes.update(cx, |f, cx| f.set_value(MINUTES[i].to_string(), w, cx));
                cx.notify();
            }
        });
        let duration = v_flex()
            .gap_2()
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_3()
                    .child(presets)
                    .child(h_flex().gap_2().child(div().w(px(72.)).child(Input::new(&s.minutes).aria_label(tr("Dakika", "Minutes")))).child(tr("dakika", "minutes"))),
            )
            .when(s.minutes_error, |d| d.child(div().text_sm().text_color(t.red).child(tr("1 ile 180 arasında bir sayı yaz.", "Type a number from 1 to 180."))));
        let mbps = 1.3 + if audio_only { 0. } else { d.bitrate_kbps as f64 / 1000. };
        let need = minutes.map(|m| megabytes((m as f64 * 60. * mbps / 8. * 1e6) as u64));
        let storage_hint = match (need, ram) {
            (Some(n), true) => tf!("Kaydedene kadar yaklaşık {n} bellek kullanır. Oyuna bellek yetmiyorsa diski seç.", "Uses about {n} of memory until you save. Choose disk if your game runs short of memory."),
            (Some(n), false) => tf!("Kaydedene kadar diskte yaklaşık {n} yer tutar ve sürekli yazar.", "Takes about {n} on disk until you save, and writes constantly."),
            _ => String::new(),
        };
        let storage = pick("storage", vec![tr("Bellekte (RAM)", "In memory (RAM)").into(), tr("Diskte", "On disk").into()], !ram as usize, cx, |ui, i, _, cx| {
            ui.draft(cx, |c| c.storage = if i == 0 { Storage::Ram } else { Storage::Disk })
        });
        let folder = if d.output_dir.as_os_str().is_empty() { tr("Videolar\\altf10", "Videos\\altf10").into() } else { d.output_dir.display().to_string() };
        let folder = h_flex().gap_3().child(div().min_w_0().truncate().child(folder)).child(Button::new("choose").label(tr("Klasörü değiştir", "Change folder")).on_click(cx.listener(
            |_, _, window, cx| {
                let ask = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: None });
                cx.spawn_in(window, async move |this, cx| {
                    if let Ok(Ok(Some(p))) = ask.await {
                        let _ = this.update(cx, |ui, cx| ui.draft(cx, |c| c.output_dir = p.into_iter().next().unwrap_or_default()));
                    }
                })
                .detach();
            },
        )));

        // Elle yazılmış ara değer listede kaybolmasın.
        let with = |mut v: Vec<u32>, now: u32| {
            if !v.contains(&now) {
                v.push(now);
                v.sort();
            }
            v
        };
        let rates = with(vec![5_000, 10_000, 20_000, 40_000], d.bitrate_kbps);
        let quality = pick(
            "quality",
            rates
                .iter()
                .map(|r| match r {
                    5_000 => tr("Küçük dosya", "Small file").into(),
                    10_000 => tr("Dengeli", "Balanced").into(),
                    20_000 => tr("Yüksek", "High").into(),
                    40_000 => tr("En yüksek", "Highest").into(),
                    r => format!("{} Mbps", r / 1000),
                })
                .collect(),
            rates.iter().position(|r| *r == d.bitrate_kbps).unwrap_or(0),
            cx,
            {
                let rates = rates.clone();
                move |ui, i, _, cx| ui.draft(cx, |c| c.bitrate_kbps = rates[i])
            },
        );
        let speeds = with(vec![30, 60, 120], d.fps);
        let fps = pick("fps", speeds.iter().map(|f| f.to_string()).collect(), speeds.iter().position(|f| *f == d.fps).unwrap_or(0), cx, {
            let speeds = speeds.clone();
            move |ui, i, _, cx| ui.draft(cx, |c| c.fps = speeds[i])
        });

        let device_list = |mic: bool, cx: &mut Cx| match &s.devices {
            None => h_flex().gap_2().child(Spinner::new().small()).child(tr("Cihazlar aranıyor", "Looking for devices")).into_any_element(),
            Some(all) => {
                let rows: Vec<_> = all
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| is_mic(n) == mic)
                    .map(|(i, name)| {
                        let low = name.to_lowercase();
                        let on = !d.exclude.iter().any(|x| !x.is_empty() && low.contains(&x.to_lowercase()));
                        let (short, device) = track_name(name);
                        let n = name.clone();
                        h_flex()
                            .gap_3()
                            .child(Switch::new(("device", i)).checked(on).accessibility_label(name.clone()).on_change(cx.listener(move |ui, on: &bool, _, cx| {
                                let (on, n) = (*on, n.clone());
                                ui.draft(cx, |c| {
                                    if on {
                                        let low = n.to_lowercase();
                                        c.exclude.retain(|x| !low.contains(&x.to_lowercase()));
                                    } else {
                                        c.exclude.push(n);
                                    }
                                })
                            })))
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .child(div().truncate().child(short.to_string()))
                                    .when(!device.is_empty(), |d| d.child(muted(device.to_string(), cx).truncate().text_xs())),
                            )
                    })
                    .collect();
                if rows.is_empty() { muted(tr("Cihaz bulunamadı", "No devices found"), cx).into_any_element() } else { v_flex().gap_2().children(rows).into_any_element() }
            }
        };
        let outputs = device_list(false, cx);
        let mics = device_list(true, cx);

        let transcribe = Switch::new("stt").checked(d.transcribe).accessibility_label(tr("Kaydedince yazıya dök", "Transcribe after saving")).on_change(cx.listener(|ui, on: &bool, _, cx| {
            let on = *on;
            ui.draft(cx, |c| c.transcribe = on)
        }));
        let mut codes: Vec<String> = ["tr", "en", "auto"].map(String::from).to_vec();
        if !codes.contains(&d.language) {
            codes.push(d.language.clone());
        }
        let names = codes.iter().map(|c| match c.as_str() { "tr" => tr("Türkçe", "Turkish").into(), "en" => tr("İngilizce", "English").into(), "auto" => tr("Otomatik bul", "Detect automatically").into(), c => c.to_string() });
        let language = pick("language", names.collect(), codes.iter().position(|c| *c == d.language).unwrap_or(0), cx, {
            let codes = codes.clone();
            move |ui, i, _, cx| ui.draft(cx, |c| c.language = codes[i].clone())
        });

        let mut recording = vec![section(
            tr("Kayıt", "Recording"),
            vec![
                row(tr("Ne kaydedilsin", "What to record"), String::new(), mode.into_any_element()),
                row(tr("Ne kadar geriye gidilsin", "How far back"), tr("Kısayola basınca kaydedilen süre", "Length saved when you press the shortcut").into(), duration.into_any_element()),
                row(tr("Kısayol", "Shortcut"), tr("Oyundayken de çalışır", "Works in games too").into(), self.hotkey_control(s, Hotkey::Save, cx)),
                row(tr("Son dakikalar nerede beklesin", "Where to keep the last minutes"), storage_hint, storage.into_any_element()),
                row(tr("Klip klasörü", "Clip folder"), String::new(), folder.into_any_element()),
            ],
        )];
        if !audio_only {
            recording.push(section(
                tr("Görüntü", "Video"),
                vec![
                    row(tr("Kalite", "Quality"), tr("Yükseldikçe klip büyür", "Higher quality makes bigger clips").into(), quality.into_any_element()),
                    row(tr("Saniyedeki kare (FPS)", "Frames per second (FPS)"), String::new(), fps.into_any_element()),
                ],
            ));
        }
        let mut sound = vec![section(
            tr("Kaydedilen sesler", "Recorded audio"),
            vec![
                row(tr("Bilgisayardan çıkanlar", "Computer audio"), tr("Her biri klipte ayrı kanal olur. Kapattığın hiç kaydedilmez.", "Each becomes its own track in the clip. Ones you turn off are never recorded.").into(), outputs),
                row(tr("Mikrofonlar", "Microphones"), String::new(), mics),
            ],
        )];
        sound.push(section(
            tr("Konuşma metni", "Transcripts"),
            vec![
                row(tr("Kaydedince yazıya dök", "Transcribe after saving"), tr("Arka planda, bu bilgisayarda yapılır", "Runs in the background on this computer").into(), transcribe.into_any_element()),
                row(tr("Konuşulan dil", "Spoken language"), String::new(), language.into_any_element()),
            ],
        ));
        let on = |id: &'static str, label: &'static str, now: bool, set: fn(&mut Config, bool), cx: &mut Cx| {
            Switch::new(id)
                .checked(now)
                .accessibility_label(label)
                .on_change(cx.listener(move |ui, on: &bool, _, cx| {
                    let on = *on;
                    ui.draft(cx, |c| set(c, on))
                }))
                .into_any_element()
        };
        let pano_on = on("pano", tr("Kopyaladıklarımı sakla", "Keep what I copy"), d.pano.on, |c, on| c.pano.on = on, cx);
        let mut pano = vec![row(
            tr("Kopyaladıklarımı sakla", "Keep what I copy"),
            tr("Yazı, link, resim ve dosyalar senin şifrenle şifrelenir.", "Text, links, images and files are encrypted with your password.").into(),
            pano_on,
        )];
        if d.pano.on {
            let spans = |id, all: Vec<u64>, now: u64, name: fn(u64) -> String, set: fn(&mut Config, u64), cx: &mut Cx| {
                let mut all = all;
                if !all.contains(&now) {
                    all.insert(0, now);
                }
                let at = all.iter().position(|v| *v == now).unwrap_or(0);
                pick(id, all.iter().map(|v| name(*v)).collect(), at, cx, move |ui, i, _, cx| ui.draft(cx, |c| set(c, all[i]))).into_any_element()
            };
            let lock = spans(
                "lock",
                vec![5, 15, 60, 480, 0],
                d.pano.lock_minutes,
                |m| match m {
                    0 => tr("Kilitlenmesin", "Never").into(),
                    m if m % 60 == 0 => tf!("{} saat", "{} h", m / 60),
                    m => tf!("{m} dk", "{m} min"),
                },
                |c, m| c.pano.lock_minutes = m,
                cx,
            );
            let keep = spans(
                "keep",
                vec![7, 30, 90, 0],
                d.pano.keep_days,
                |d| if d == 0 { tr("Silinmesin", "Forever").into() } else { tf!("{d} gün", "{d} days") },
                |c, d| c.pano.keep_days = d,
                cx,
            );
            let taken = s.saved.pano.on && s.saved.pano.hotkey == d.pano.hotkey && pano::hotkey_taken(&self.cfg);
            let hotkey = v_flex()
                .gap_2()
                .child(self.hotkey_control(s, Hotkey::Pano, cx))
                .when(taken, |d| d.child(div().text_sm().text_color(t.red).child(tr("Bu tuşlar başka programda kullanılıyor. Değiştir.", "Another program uses these keys. Change them."))))
                .into_any_element();
            pano.push(row(tr("Pano kısayolu", "Clipboard shortcut"), tr("Geçmişi her yerden açar", "Opens the history from anywhere").into(), hotkey));
            pano.push(row(tr("Ne zaman kilitlensin", "When to lock"), tr("Pano penceresini son kullanışından sonra. ", "After you last used the clipboard window. ").to_string()
                    + if cfg!(windows) { tr("Windows kilitlenince ya da kapanınca her durumda kilitlenir.", "It always locks when Windows locks or shuts down.") } else { tr("Bilgisayar kapanınca her durumda kilitlenir.", "It always locks when the computer shuts down.") }, lock));
            pano.push(row(tr("Ne kadar saklansın", "How long to keep"), tr("Sabitlediklerin süreden etkilenmez", "Pinned copies are not affected").into(), keep));
        }
        let has_vault = vault::exists(&s.pano_dir);
        let field = |i: usize, label, cx: &Cx| password_field(&s.pass[i], label, s.pass_error.filter(|(n, _)| *n == i).map(|(_, e)| e), s.busy, cx);
        let lost = tr("Unutursan kopyalar geri getirilemez; hiçbir yerde yazmaz. En az 8 karakter önerilir.", "If you forget it, your copies cannot be recovered. It is not stored anywhere. Use at least 8 characters.");
        if s.needs_vault() {
            let fields = v_flex().max_w(px(320.)).gap_3().child(field(1, tr("Yeni şifre", "New password"), cx)).child(field(2, tr("Yeni şifre, tekrar", "New password again"), cx));
            pano.insert(1, row(tr("Şifre belirle", "Set a password"), lost.into(), fields.into_any_element()));
        }
        let mut pano = vec![section(tr("Pano geçmişi", "Clipboard history"), pano)];
        if has_vault {
            let control = if s.changing {
                v_flex()
                    .max_w(px(320.))
                    .gap_3()
                    .child(field(0, tr("Şimdiki şifre", "Current password"), cx))
                    .child(field(1, tr("Yeni şifre", "New password"), cx))
                    .child(field(2, tr("Yeni şifre, tekrar", "New password again"), cx))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Button::new("set-pass").primary().label(tr("Şifreyi değiştir", "Change password")).loading(s.busy).on_click(cx.listener(|ui, _, w, cx| ui.set_password(w, cx))))
                            .child(Button::new("keep-pass").ghost().label(tr("Vazgeç", "Cancel")).disabled(s.busy).on_click(cx.listener(|ui, _, w, cx| {
                                if let Some(s) = &mut ui.settings {
                                    s.clear_pass(w, cx);
                                    cx.notify();
                                }
                            }))),
                    )
            } else {
                v_flex().items_start().child(Button::new("change-pass").label(tr("Şifreyi değiştir", "Change password")).on_click(cx.listener(|ui, _, w, cx| {
                    if let Some(s) = &mut ui.settings {
                        s.changing = true;
                        s.pass[0].focus_handle(cx).focus(w, cx);
                        cx.notify();
                    }
                })))
            };
            let reset = h_flex().child(Button::new("reset").danger().label(tr("Kasayı sil", "Delete vault")).on_click(cx.listener(|ui, _, w, cx| ui.ask_reset(w, cx))));
            pano.push(section(
                tr("Pano şifresi", "Clipboard password"),
                vec![
                    row(tr("Şifre", "Password"), lost.into(), control.into_any_element()),
                    row(tr("Şifreni mi unuttun?", "Forgot your password?"), tr("Kasayı silip yeni şifreyle baştan başlayabilirsin.", "You can delete the vault and start over with a new password.").into(), reset.into_any_element()),
                ],
            ));
        }
        let covers = on("covers", tr("Küçük resimleri diskte sakla", "Keep thumbnails on disk"), d.keep_covers, |c, on| c.keep_covers = on, cx);
        recording.push(section(
            tr("Klip listesi", "Clip list"),
            vec![row(tr("Küçük resimleri diskte sakla", "Keep thumbnails on disk"), tr("Liste daha hızlı dolar. Kapatınca saklananlar silinir.", "The list loads faster. Turning this off deletes the stored ones.").into(), covers)],
        ));
        // Dili bilmeyen de bulabilsin diye başlık ve seçenekler her dilde aynı.
        let english = if d.ui_language.is_empty() { en() } else { d.ui_language != "tr" };
        let ui_language = pick("ui-language", vec!["Türkçe".into(), "English".into()], english as usize, cx, |ui, i, _, cx| {
            ui.draft(cx, |c| c.ui_language = ["tr", "en"][i].into())
        });
        let startup_label = tr("Bilgisayar açılınca başlat", "Start with the computer");
        let startup = Switch::new("startup").checked(s.startup).accessibility_label(startup_label).on_change(cx.listener(|ui, on: &bool, _, cx| {
            if let Some(s) = &mut ui.settings {
                s.startup = *on;
                cx.notify();
            }
        }));
        let update = on("auto-update", tr("Kendiliğinden güncelle", "Update automatically"), d.auto_update, |c, on| c.auto_update = on, cx);
        let mut app = vec![
            row("Dil / Language", tr("Menüler ve mesajlar", "Menus and messages").into(), ui_language.into_any_element()),
            row(startup_label, tr("Kayıt arka planda kendiliğinden başlar", "Recording starts by itself in the background").into(), startup.into_any_element()),
        ];
        // Yalnızca indirilen Windows paketi kendini günceller.
        if crate::update::home().is_some() {
            app.push(row(
                tr("Kendiliğinden güncelle", "Update automatically"),
                tf!("Şu anki sürüm {}. Yenisi arkada iner, altf10 yeniden açılınca kurulur.", "Current version: {}. New ones download in the background and install the next time altf10 starts.", env!("CARGO_PKG_VERSION")),
                update,
            ));
        }
        recording.push(section(tr("Uygulama", "App"), app));
        let dirty = s.dirty(cx);
        let restarts = minutes != Some(s.saved.minutes) || !s.draft.same_recording(&s.saved);
        let sections = match s.tab {
            RECORDING_TAB => recording,
            PANO_TAB => pano,
            LOG_TAB => vec![self.log_view(s, cx)],
            _ => sound,
        };
        let tabs = pick("settings-tabs", [tr("Kayıt", "Recording"), tr("Ses ve yazı", "Audio and text"), tr("Pano", "Clipboard"), tr("Günlük", "Log")].map(String::from).to_vec(), s.tab, cx, |ui, i, _, cx| {
            if let Some(s) = &mut ui.settings {
                s.tab = i;
                cx.notify();
            }
            ui.load_log(cx);
        });
        let page = v_flex().id("settings-page").flex_1().min_h_0().w_full().overflow_y_scroll().child(
            v_flex()
                .w_full()
                .max_w(px(860.))
                .mx_auto()
                .px_6()
                .py_6()
                .gap_6()
                .child(
                    h_flex()
                        .gap_2()
                        .child(icon_button("leave", IconName::ArrowLeft, tr("Kliplere dön", "Back to clips"), "Esc").on_click(cx.listener(|ui, _, w, cx| ui.close_settings(w, cx))))
                        .child(div().text_xl().font_weight(FontWeight::MEDIUM).child(tr("Ayarlar", "Settings"))),
                )
                .child(tabs)
                .children(sections),
        );
        let bar = dirty.then(|| {
            div().flex_none().w_full().border_t_1().border_color(t.border).bg(t.title_bar).child(
                h_flex()
                    .w_full()
                    .max_w(px(860.))
                    .mx_auto()
                    .px_6()
                    .py_3()
                    .gap_2()
                    .child(muted(if restarts { tr("Kaydedince bekleyen dakikalar silinir ve kayıt baştan başlar.", "Saving clears the buffered minutes and restarts recording.") } else { tr("Kaydedilmemiş değişiklik var.", "You have unsaved changes.") }, cx).flex_1().min_w_0().text_sm())
                    .child(Button::new("back").ghost().label(tr("Değişiklikleri at", "Discard changes")).on_click(cx.listener(|ui, _, w, cx| ui.close_settings(w, cx))))
                    .child(Button::new("apply").primary().label(tr("Ayarları kaydet", "Save settings")).loading(s.busy).on_click(cx.listener(|ui, _, w, cx| ui.save_settings(w, cx)))),
            )
        });
        v_flex().size_full().child(page).children(bar)
    }

    fn on_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Cx) {
        let key = e.keystroke.key.as_str();
        if key == "escape" {
            match (self.cinema, self.settings.is_some()) {
                (true, _) => self.set_cinema(false, window, cx),
                // Kaydedilmemiş değişiklik Esc ile kaybolmasın.
                (_, true) if self.settings.as_ref().is_some_and(|s| !s.dirty(cx) && !s.typed(cx)) => self.close_settings(window, cx),
                _ => {}
            }
            return;
        }
        // Düğme ve çubuklar kendi tuşlarını kullanır.
        if !self.focus.is_focused(window) || self.settings.is_some() || e.keystroke.modifiers.modified() {
            return;
        }
        match key {
            "space" => self.toggle_play(cx),
            "left" => self.skip(-5., cx),
            "right" => self.skip(5., cx),
            "up" => self.step_clip(-1, window, cx),
            "down" => self.step_clip(1, window, cx),
            "f" => self.set_cinema(!self.cinema, window, cx),
            "f2" => self.start_rename(window, cx),
            "delete" => self.ask_delete(window, cx),
            _ => {}
        }
    }
}

impl Render for Ui {
    fn render(&mut self, window: &mut Window, cx: &mut Cx) -> impl IntoElement {
        let width = window.viewport_size().width;
        let cinema = self.cinema && self.open.is_some();
        let main = match &self.settings {
            Some(s) => self.settings_view(s, cx).into_any_element(),
            None => self.main_view(width >= px(1180.), cx),
        };
        let list = self.settings.is_none() && !cinema;
        let side = list.then(|| self.sidebar(if width >= px(1180.) { px(320.) } else { px(280.) }, cx));
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .on_key_down(cx.listener(|ui, e: &KeyDownEvent, w, cx| ui.on_key(e, w, cx)))
            .when(!cinema, |d| d.child(self.title_bar(cx)))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_start()
                    .children(side)
                    .child(div().flex_1().min_w_0().h_full().track_focus(&self.focus).child(main)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn marks_words_in_the_original_text() {
        let found = |t: &str, q: &str| highlights(t, &text::fold(q)).into_iter().map(|r| t[r].to_string()).collect::<Vec<_>>();
        assert_eq!(found("İkinci KAPIYI şimdi aç", "kapı simdi"), ["KAPI", "şimdi"]);
        assert_eq!(found("İİ ışık", "isik"), ["ışık"]);
        assert_eq!(found("baba", "ba ab"), ["baba"]);
        assert!(found("merhaba", "").is_empty());
    }

    #[::core::prelude::v1::test]
    fn theme_file_is_valid() {
        let t: ThemeConfig = toml::from_str(include_str!("theme.toml")).unwrap();
        assert_eq!(t.name, "altf10");
    }
}
