//! 统计页：下载趋势折线 + 来源分布柱状 + 汇总卡片（当前为模拟数据）。
//! 绘制模仿 gpui-kit plot 的思路：数据域线性映射到像素域（ScaleLinear）+
//! 折线/数据点（canvas paint API）；柱状图直接用 div 高度百分比。

use gpui::{
    Context, FontWeight, InteractiveElement, ParentElement, PathBuilder, Pixels, Styled, div, fill, point, px,
    relative, rgb, rgba, size,
};

use crate::{RepriseApp, widgets};

/// 模拟数据：近 14 天下载曲目数。
const TREND: &[usize] = &[6, 11, 4, 9, 14, 7, 12, 18, 9, 15, 22, 13, 8, 17];
/// 模拟数据：各来源近 30 天下载量。
const BY_SOURCE: &[(&str, usize)] = &[("apple", 86), ("qobuz", 41), ("netease", 63)];

impl RepriseApp {
    pub fn view_stats(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        // 汇总卡片（模拟数据）。
        let cards: [(&str, String, &str); 4] = [
            ("stats_total", "214".into(), "arrow-down-tray"),
            ("stats_month", "63".into(), "bars-arrow-up"),
            ("stats_tracks", "1284".into(), "musical-note"),
            ("stats_success", "97%".into(), "check"),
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

        let trend = self.stats_trend_card(cx);
        let source = self.stats_source_card();

        widgets::page()
            .child(card_row)
            .child(trend)
            .child(source)
    }

    /// 折线卡片：标题 + 绘图区（canvas 网格/折线 + div 叠加 y 刻度）+ 底部日期刻度。
    fn stats_trend_card(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let pal = self.pal();
        let data: Vec<usize> = TREND.to_vec();
        let accent = pal.accent;
        let border = pal.border;
        let max = data.iter().max().copied().unwrap_or(1).max(1) as f32 * 1.2;
        let y_labels: Vec<String> = (0..=4)
            .rev()
            .map(|step| format!("{}", (max * step as f32 / 4.0).round() as usize))
            .collect();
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
                        // y 轴刻度（div 文本，不进 canvas）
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
                                    draw_line_chart(&data, accent, border, bounds, window);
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
                    .children(["-14d", "-7d", "today"].map(|l| div().child(l))),
            )
    }

    /// 来源分布柱状图：柱体用 div 高度百分比（无需 canvas）。
    fn stats_source_card(&mut self) -> gpui::Div {
        let pal = self.pal();
        let max = BY_SOURCE.iter().map(|(_, v)| *v).max().unwrap_or(1);
        let mut bars = div().flex().items_end().gap_4().h(px(160.0)).px(px(8.0));
        for (key, value) in BY_SOURCE {
            let height = relative(*value as f32 / max as f32);
            bars = bars.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .flex_1()
                    .h_full()
                    .justify_end()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(pal.muted))
                            .child(format!("{value}")),
                    )
                    .child(
                        div()
                            .w(px(48.0))
                            .h(height)
                            .rounded_t(px(4.0))
                            .bg(rgb(pal.accent)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(pal.muted))
                            .child(self.t(&format!("src_{key}"))),
                    ),
            );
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
                    .child(self.t("stats_by_source")),
            )
            .child(bars)
    }
}

/// 折线图：横向网格 + 折线（PathBuilder stroke）+ 数据点（paint_quad 圆点）。
/// 坐标映射即 ScaleLinear 思路：domain [0, max] → range [bottom, top]。
fn draw_line_chart(
    data: &[usize],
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
    let max = data.iter().max().copied().unwrap_or(1).max(1) as f32 * 1.2;
    let y = |v: f32| pad + inner_h * (1.0 - v / max);
    let x = |i: usize| pad + inner_w * (i as f32 / (data.len() - 1) as f32);

    // 横向网格（5 条，含顶/底）
    let grid = rgba(((border & 0xffffff) << 8) | 0x66);
    for step in 0..=4u32 {
        let gy = y(max * step as f32 / 4.0);
        window.paint_quad(fill(
            gpui::Bounds::new(
                point(bounds.origin.x + px(pad), bounds.origin.y + px(gy)),
                size(px(inner_w), px(1.0)),
            ),
            grid,
        ));
    }

    let accent = rgba(((accent & 0xffffff) << 8) | 0xE6);
    let mut builder = PathBuilder::stroke(px(2.0));
    for (index, value) in data.iter().enumerate() {
        let px_x = bounds.origin.x + px(x(index));
        let px_y = bounds.origin.y + px(y(*value as f32));
        if index == 0 {
            builder.move_to(point(px_x, px_y));
        } else {
            builder.line_to(point(px_x, px_y));
        }
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, accent);
    }
    for (index, value) in data.iter().enumerate() {
        let radius = 3.0;
        window.paint_quad(
            fill(
                gpui::Bounds::new(
                    point(
                        bounds.origin.x + px(x(index) - radius),
                        bounds.origin.y + px(y(*value as f32) - radius),
                    ),
                    size(px(radius * 2.0), px(radius * 2.0)),
                ),
                accent,
            )
            .corner_radii(px(radius)),
        );
    }
}
