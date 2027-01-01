//! 统计页：播放统计（折线趋势 + 最常播放 + 汇总卡）。
//! 图表用 `plot/`（移植自 gpui-base，Apache-2.0）的 ScaleLinear/Line/Area 自绘。

use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    Context, FontWeight, InteractiveElement, ParentElement, Pixels, Styled, div, fill, point, px,
    relative, rgb, size,
};
use gpui::prelude::FluentBuilder;

use crate::plot::{
    scale::Scale, shape::Line, Curve, ScaleLinear,
};
use crate::{RepriseApp, widgets};

/// 折线/面积图数据点。
struct TrendPoint {
    label: String,
    count: f64,
}

impl RepriseApp {
    pub fn view_stats(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let db = crate::view_library::open_library_db();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let total = db.as_ref().and_then(|db| db.play_count_total().ok()).unwrap_or(0);
        let week = db
            .as_ref()
            .and_then(|db| db.play_count_since(now - 7 * 86400).ok())
            .unwrap_or(0);
        let month = db
            .as_ref()
            .and_then(|db| db.play_count_since(now - 30 * 86400).ok())
            .unwrap_or(0);
        let lib_tracks = db.as_ref().and_then(|db| db.track_count().ok()).unwrap_or(0);
        let trend: Vec<TrendPoint> = db
            .as_ref()
            .and_then(|db| db.play_trend_days(14).ok())
            .map(|days| {
                days.into_iter()
                    .map(|(label, count)| TrendPoint {
                        label,
                        count: count as f64,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let top = db
            .as_ref()
            .and_then(|db| db.top_played_tracks(10).ok())
            .unwrap_or_default();

        // 汇总卡片。
        let cards: [(&str, String, &str); 4] = [
            ("stats_total", total.to_string(), "player-play"),
            ("stats_week", week.to_string(), "bars-arrow-up"),
            ("stats_month", month.to_string(), "arrow-down-tray"),
            ("stats_tracks", lib_tracks.to_string(), "musical-note"),
        ];
        let mut card_row = div().flex().flex_wrap().gap_3();
        for (key, value, icon) in cards {
            card_row = card_row.child(
                widgets::panel(pal)
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p(px(14.0))
                    .min_w(px(150.0))
                    .flex_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_sm()
                            .text_color(rgb(pal.muted))
                            .child(crate::icons::icon(icon, pal.muted, 14.0))
                            .child(self.t(key)),
                    )
                    .child(
                        div()
                            .text_size(px(24.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(pal.fg))
                            .child(value),
                    ),
            );
        }

        let trend_card = self.stats_trend_card(&trend, cx);
        let top_card = self.stats_top_card(&top, cx);

        widgets::page()
            .child(card_row)
            .child(trend_card)
            .child(top_card)
    }

    /// 播放趋势卡：plot 的 Area（填充）+ Line（描边）canvas 自绘，y 刻度用 div 叠加。
    fn stats_trend_card(&mut self, trend: &[TrendPoint], cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let data: Vec<(f64, f64)> = trend
            .iter()
            .enumerate()
            .map(|(index, point)| (index as f64, point.count))
            .collect();
        let max = trend
            .iter()
            .map(|point| point.count)
            .fold(1.0f64, f64::max)
            * 1.2;
        let y_labels: Vec<String> = (0..=4)
            .rev()
            .map(|step| format!("{}", (max * f64::from(step) / 4.0).round() as i64))
            .collect();
        let accent = pal.accent;
        let border = pal.border;
        widgets::panel(pal)
            .flex()
            .flex_col()
            .gap_2()
            .p(px(14.0))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(pal.fg))
                    .child(self.t("stats_trend")),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .h(px(200.0))
                    .child(
                        // y 轴刻度（div 文本）
                        div()
                            .flex()
                            .flex_col()
                            .justify_between()
                            .items_end()
                            .w(px(28.0))
                            .py(px(2.0))
                            .text_xs()
                            .text_color(rgb(pal.muted))
                            .children(y_labels.into_iter().map(|l| div().child(l))),
                    )
                    .child(
                        div()
                            .id("stats-chart")
                            .flex_1()
                            .h_full()
                            .occlude()
                            .child(gpui::canvas(
                                move |_, _, _| {},
                                move |bounds, _, window, _| {
                                    draw_trend_chart(&data, max, accent, border, bounds, window);
                                },
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .pl(px(30.0))
                    .text_xs()
                    .text_color(rgb(pal.muted))
                    .children(
                        trend
                            .iter()
                            .enumerate()
                            .filter(|(index, _)| index % 4 == 0 || index + 1 == trend.len())
                            .map(|(_, point)| div().child(point.label.clone())),
                    ),
            )
    }

    /// 最常播放 Top 10 列表；无数据时在卡内显示空态提示。
    fn stats_top_card(&mut self, top: &[(String, String, i64)], cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let max_count = top.iter().map(|(_, _, count)| *count).max().unwrap_or(1);
        let mut rows = div().flex().flex_col().gap_1();
        for (index, (title, artist, count)) in top.iter().enumerate() {
            let width = relative(*count as f32 / max_count as f32);
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px(px(4.0))
                    .h(px(28.0))
                    .rounded(px(6.0))
                    .when(index % 2 == 1, |el| el.bg(rgb(pal.card_hover)))
                    .child(
                        div()
                            .w(px(20.0))
                            .text_center()
                            .text_sm()
                            .text_color(rgb(pal.muted))
                            .child(format!("{}", index + 1)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(pal.fg))
                                    .truncate()
                                    .child(title.clone()),
                            )
                            .when(!artist.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(pal.muted))
                                        .truncate()
                                        .child(artist.clone()),
                                )
                            }),
                    )
                    .child(
                        // 播放次数条（div 宽度百分比）
                        div()
                            .w(px(120.0))
                            .h(px(6.0))
                            .rounded_full()
                            .bg(rgb(pal.card_hover))
                            .child(div().h_full().w(width).rounded_full().bg(rgb(pal.accent))),
                    )
                    .child(
                        div()
                            .w(px(32.0))
                            .text_right()
                            .text_sm()
                            .text_color(rgb(pal.muted))
                            .child(format!("{count}")),
                    ),
            );
        }
        let mut body = div().flex().flex_col();
        if top.is_empty() {
            body = body.child(
                div()
                    .py(px(20.0))
                    .text_center()
                    .text_sm()
                    .text_color(rgb(pal.muted))
                    .child(self.t("stats_empty_hint")),
            );
        } else {
            body = body.child(rows);
        }
        widgets::panel(pal)
            .flex()
            .flex_col()
            .gap_2()
            .p(px(14.0))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(pal.fg))
                    .child(self.t("stats_top")),
            )
            .child(body)
    }
}

/// 播放趋势图：横向网格 + Area 填充 + Line 描边（plot 移植形状）。
fn draw_trend_chart(
    data: &[(f64, f64)],
    max: f64,
    accent: u32,
    border: u32,
    bounds: gpui::Bounds<Pixels>,
    window: &mut gpui::Window,
) {
    let width = f32::from(bounds.size.width);
    let height = f32::from(bounds.size.height);
    if width <= 0.0 || height <= 0.0 || data.len() < 2 {
        return;
    }
    let pad = 8.0;
    let inner_w = width - pad * 2.0;
    let inner_h = height - pad * 2.0;
    // ScaleLinear：数据域 → 像素域（y 反转，大值在上）。
    let x_scale = ScaleLinear::new(vec![0.0, (data.len() - 1) as f64], [0.0, inner_w]);
    let y_scale = ScaleLinear::new(vec![0.0, max], [inner_h, 0.0]);

    // 横向网格（5 条，含顶/底）
    let grid = gpui::rgba(((border & 0xffffff) << 8) | 0x66);
    for step in 0..=4u32 {
        let gy = y_scale.tick(&(max * f64::from(step) / 4.0)).unwrap_or(0.0);
        window.paint_quad(fill(
            gpui::Bounds::new(
                point(bounds.origin.x + px(pad), bounds.origin.y + px(gy + pad)),
                size(px(inner_w), px(1.0)),
            ),
            grid,
        ));
    }

    let accent_stroke: gpui::Background = gpui::rgb(accent).into();
    let line = Line::new()
        .data(data.iter().cloned())
        .x(move |(x, _)| x_scale.tick(x).map(|v| v + pad))
        .y(move |(_, y)| y_scale.tick(y).map(|v| v + pad))
        .stroke(accent_stroke)
        .stroke_width(px(2.0))
        .curve(Curve::Linear)
        .dot();
    line.paint(&bounds, window);
}
