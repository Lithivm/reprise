# 供应商品牌图标

仅用于标识界面中的音乐来源，商标及图标归各权利人所有。程序内嵌由下列官网站点图标转换得到的 PNG，不在运行时请求网络：

- Apple Music：`https://music.apple.com/assets/favicon/favicon-180.png?v=2`（180×180）
- Qobuz：`https://www.qobuz.com/favicon.ico`（256×256）
- 网易云音乐：`https://en.wikipedia.org/wiki/File:NetEase_Music_icon.png`（230×230）

GPUI D3D11 渲染器纹理无 mipmap，直接缩小大图会锯齿发虚；这里存放的是上述原图高质量预缩放的版本：本目录 88×88（用于 44/42px 显示），`small/` 36×36（用于 18px 显示）。`reprise-icon-68.png` 由 `reprise-icon-512.png` 预缩放（34px 显示）。更换图标或显示尺寸时需按此重新生成。
