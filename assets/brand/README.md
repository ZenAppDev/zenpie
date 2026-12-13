# ZenPie 品牌资产

全部资产都由 [`build.py`](./build.py) 用代码生成。`svg/`、`png/`、`icons/`、`web/` 下的文件不要手改。要改就改脚本，然后重新生成：

```bash
uv run assets/brand/build.py                       # 默认：5 套标准配色 SVG + 默认配色（graphite）全套栅格与图标
uv run assets/brand/build.py --readme-banner       # 只生成深浅两版 README 横幅
uv run assets/brand/build.py --all-rasters         # 为全部 5 套标准配色生成 PNG 与 ICO
uv run assets/brand/build.py --extra signature     # 追加混色扩展配色（石墨 + 一抹钴蓝）
uv run assets/brand/build.py --all                 # 生成全部扩展配色与全量栅格
```

PNG 栅格化需要 Chrome 或 Chromium，可以用 `CHROME=...` 指定用哪个。`.icns` 需要 macOS 的 `iconutil`。第一次运行会把 Geist 可变字体（OFL 1.1）下载到 `~/.cache/zenpie-brand/`。

## 符号

符号的形态来自一张 ChatGPT 草图。我们按草图轮廓密集取点测量后重建，IoU 约 0.965，并保留了草图里轻微的不对称。折纸感来自三点：

- **上折痕和 Z 通道边共线。** 上折面因此是一个三角形，看起来像纸沿这条线翻折过去。
- **角度。** 六边形边约 26.6°（2:1），色带边约 19–20°，通道边的上侧 44°、下侧 56°。
- **分角圆角。** 顶点和底点用大圆角（r 25 / 28），色带尖头很锐（r 1.5 / 2）。下块的“鼻头”是剪断的纸带端头，由一段斜切边加两个小圆角组成。

光影也照草图来：

- **上折痕锐利。** 最亮的色带直接挨着最暗的折面。
- **下折痕柔和。** 两侧色调接近，中间有 3.5 单位宽的过渡。

## 维度分档与尺寸档（借鉴 Cursor）

| 版本 | 文件后缀 | 用途 |
|---|---|---|
| **2D 平涂**（主版） | 无后缀 | logo、文档、界面里的默认用法 |
| 2.5D 渐变 | `-gradient` | 大图、官网首屏、App 图标 |
| 小尺寸版 | `-small` | ≤ 32px 时用：Z 通道加宽，尖角更圆，只用两色。≤ 32px 的图标 PNG 和 favicon 会自动用它 |

## 配色：5 阶色阶

每套配色都是 5 阶，从亮到暗依次是亮面高光、亮面、亮面暗部、折面、折面深处。明度台阶固定在草图实测值（OKLCH L 0.68 / 0.61 / 0.55 / 0.43 / 0.34）。各套之间只换色相和彩度，所以光影层次一致。

| 名称 | 类型 | 说明 |
|---|---|---|
| `graphite` | 标准（**默认**） | 纯石墨黑白灰色阶。默认 App 图标用 **light**（纸白底加石墨符号） |
| `cobalt` | 标准 | 钴蓝，和桌面端 UI 的强调色 `#2563EB` 同色系 |
| `indigo` | 标准 | 靛青 |
| `ocean` | 标准 | 深海蓝绿 |
| `midnight` | 标准 | 午夜蓝 |
| `signature` | 扩展（按需生成） | 石墨为主，只有上折面用钴蓝。不进默认产物，用 `--extra signature` 生成 |

> 石墨的**深色**图标和 Cursor 的默认 App 图标属于同一品类：轮廓都是圆角六边形，配色都是石墨灰，32px 下容易混淆。所以默认用 light 图标，和 Cursor 的默认款反过来。上线前仍然建议做一次商标检索。

每套都有浅底（`onlight`）和深底（`ondark`）两个版本，另外还有纯色单色版（`mono-ink` / `mono-white`）。

## 字标

Geist SemiBold 600，字距 −0.025em，已转为轮廓。授权为 SIL Open Font License 1.1，可以商用，也可以用在 logo 里。

横版组合的比例：大写字母高 = 符号高 / 3；字标与符号的间距 = 大写字母高 × 0.7。

## App 图标与头像

5 套配色 × dark / light，共用同一个模板：

- 画布 1024，沿用 macOS 图标模板：圆角矩形主体 824（四周各留 100），圆角半径为主体边长的 22.5%。
- **符号高度 = 主体边长 / φ**（黄金分割，约 509px）。符号按外框居中后再上移 1%，因为视觉中心比几何中心略高。
- **dark**：配色是深色渐变底（左上亮、右下暗，和符号的光源方向一致），配同色相的浅色符号。石墨是石墨底配银灰符号；扩展款 `signature` 的上折面是钴蓝。
- **light**：纸白底，配这套配色的浅底符号，外加一圈细描边。
- `-full-bleed`：无留白、无圆角，给 iOS / Android 这类由系统自己裁切的场景。
- 头像有 `circle`（符号高 = 直径 × 0.56）和 `square`（符号高 = 边长 / φ）两种，用于 GitHub 组织、社交账号和插件市场。

## 文件

| 路径 | 内容 |
|---|---|
| `svg/symbol/` | 符号：配色 × `onlight` / `ondark` × 2D / `-gradient` / `-small`，以及 `mono-ink`、`mono-white` |
| `svg/logo/` | 横版和竖版组合（配色 × 浅底 / 深底 × 2D / 渐变）、单色横版、纯字标 |
| `svg/icon/` | App 图标：配色 × dark / light × 标准 / 全出血 |
| `svg/avatar/` | 头像：配色 × dark / light × 圆形 / 方形 |
| `png/icon/graphite/` | 默认配色的 App 图标 PNG，16 到 1024 共 7 个尺寸。其余配色用 `--all-rasters` 按需生成 |
| `png/avatar/`、`png/logo/` | 默认配色的头像 512px 和横版组合 1200 宽 |
| `png/banner/` | 中英文 README 共用的深浅主题横幅（1440 × 360） |
| `icons/` | 默认配色的 dark / light `.ico` 和 `.icns`。其余配色可用 `--all-rasters` 生成 `.ico` |
| `web/` | `favicon.svg`、`favicon.ico`、`apple-touch-icon.png`（默认配色的 light 图标） |

## 使用规则

- 一律写作 **ZenPie**（P 大写），不要写成 “Zenpie”、“Zen Pie” 或 “ZenPie AI”。
- 默认用 `graphite`，App 图标默认用 light 款。其他配色是可选主题：图标结构不变，只换颜色。
- `signature` 的钴蓝只出现在上折面，不要扩到色带或下折面。
- 浅色背景用 `onlight`，深色背景用 `ondark`。日常用 2D 平涂版，渐变版只用在大尺寸上。
- ≤ 32px 时用 `-small` 版或 App 图标。
- 符号四周的留白不少于符号高度的 1/4。
