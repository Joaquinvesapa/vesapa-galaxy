# Noir design system

Project design system for gentle-design: Rose Pine Noir palette with the IBM Plex Editorial type system. Generated from the global skill `noir-design-system`; the only source of truth is `agents/skills/noir-design-system/assets/tokens.json`. Use only the tokens below; add none without updating that file.

## Color layers

Backgrounds from darkest to lightest, plus separators and selection. Body text on any layer passes AA.

| Token | Value | Source |
| --- | --- | --- |
| `crust` | `#020106` | `agents/skills/noir-design-system/assets/tokens.json` |
| `base` | `#07040e` | `agents/skills/noir-design-system/assets/tokens.json` |
| `surface` | `#0f0a17` | `agents/skills/noir-design-system/assets/tokens.json` |
| `overlay` | `#1a1523` | `agents/skills/noir-design-system/assets/tokens.json` |
| `border` | `#25202e` | `agents/skills/noir-design-system/assets/tokens.json` |
| `selection` | `#382f48` | `agents/skills/noir-design-system/assets/tokens.json` |

## Text colors

`muted` passes AA only on `base` and `crust` (4.50:1 on `surface`, 4.12:1 on `overlay`): never use it for small text on `overlay`.

| Token | Value | Source |
| --- | --- | --- |
| `text` | `#e0def4` | `agents/skills/noir-design-system/assets/tokens.json` |
| `subtle` | `#908caa` | `agents/skills/noir-design-system/assets/tokens.json` |
| `muted` | `#7a7694` | `agents/skills/noir-design-system/assets/tokens.json` |

## Accent colors

Rose is the only brand color; the other accents carry state. `pine` is for decoration and large type on base only.

| Token | Value | Source |
| --- | --- | --- |
| `love` | `#eb6f92` | `agents/skills/noir-design-system/assets/tokens.json` |
| `gold` | `#f6c177` | `agents/skills/noir-design-system/assets/tokens.json` |
| `rose` | `#ea9a97` | `agents/skills/noir-design-system/assets/tokens.json` |
| `pine` | `#3e8fb0` | `agents/skills/noir-design-system/assets/tokens.json` |
| `foam` | `#9ccfd8` | `agents/skills/noir-design-system/assets/tokens.json` |
| `iris` | `#c4a7e7` | `agents/skills/noir-design-system/assets/tokens.json` |
| `green` | `#8ecfa4` | `agents/skills/noir-design-system/assets/tokens.json` |
| `blue` | `#8eb1f1` | `agents/skills/noir-design-system/assets/tokens.json` |

## Semantic colors

Primary button = `primary` background with `on-primary` text. Links and the focus ring use iris. Status is never color-only: pair every state with a label and a distinct dot shape.

| Token | Value | Source |
| --- | --- | --- |
| `primary` | `#ea9a97` | `agents/skills/noir-design-system/assets/tokens.json` |
| `primary-hover` | `#f1b2b0` | `agents/skills/noir-design-system/assets/tokens.json` |
| `on-primary` | `#07040e` | `agents/skills/noir-design-system/assets/tokens.json` |
| `link` | `#c4a7e7` | `agents/skills/noir-design-system/assets/tokens.json` |
| `link-hover` | `#e0def4` | `agents/skills/noir-design-system/assets/tokens.json` |
| `focus` | `#c4a7e7` | `agents/skills/noir-design-system/assets/tokens.json` |
| `success` | `#8ecfa4` | `agents/skills/noir-design-system/assets/tokens.json` |
| `on-success` | `#07040e` | `agents/skills/noir-design-system/assets/tokens.json` |
| `info` | `#8eb1f1` | `agents/skills/noir-design-system/assets/tokens.json` |
| `on-info` | `#07040e` | `agents/skills/noir-design-system/assets/tokens.json` |
| `warning` | `#f6c177` | `agents/skills/noir-design-system/assets/tokens.json` |
| `on-warning` | `#07040e` | `agents/skills/noir-design-system/assets/tokens.json` |
| `danger` | `#eb6f92` | `agents/skills/noir-design-system/assets/tokens.json` |
| `on-danger` | `#07040e` | `agents/skills/noir-design-system/assets/tokens.json` |

## Font families

Serif for headings and prose display, sans for UI and body, mono for code and terminal. Web: self-host `@fontsource/ibm-plex-*`. Terminal/TUI: `BlexMono Nerd Font` (Arch `ttf-ibmplex-mono-nerd`).

| Token | Value | Source |
| --- | --- | --- |
| `font-serif` | `"IBM Plex Serif", ui-serif, Georgia, serif` | `agents/skills/noir-design-system/assets/tokens.json` |
| `font-sans` | `"IBM Plex Sans", ui-sans-serif, system-ui, sans-serif` | `agents/skills/noir-design-system/assets/tokens.json` |
| `font-mono` | `"IBM Plex Mono", ui-monospace, Menlo, Consolas, monospace` | `agents/skills/noir-design-system/assets/tokens.json` |
| `font-nerd-mono` | `"BlexMono Nerd Font", "IBM Plex Mono", "Symbols Nerd Font", ui-monospace, monospace` | `agents/skills/noir-design-system/assets/tokens.json` |

## Typography

Type scale 12 / 14 / 16 / 20 / 24 / 32 / 48 / 64. Value format: face, weight, size/line-height, letter-spacing.

| Token | Value | Source |
| --- | --- | --- |
| `type-caption` | `sans 400 12px/18px ls 0.04em` | `agents/skills/noir-design-system/assets/tokens.json` |
| `type-body-sm` | `sans 400 14px/22px ls 0` | `agents/skills/noir-design-system/assets/tokens.json` |
| `type-body` | `sans 400 16px/26px ls 0` | `agents/skills/noir-design-system/assets/tokens.json` |
| `type-h4` | `serif 600 20px/28px ls 0` | `agents/skills/noir-design-system/assets/tokens.json` |
| `type-h3` | `serif 400 24px/32px ls 0` | `agents/skills/noir-design-system/assets/tokens.json` |
| `type-h2` | `serif 400 32px/40px ls -0.005em` | `agents/skills/noir-design-system/assets/tokens.json` |
| `type-h1` | `serif 400 48px/54px ls -0.01em` | `agents/skills/noir-design-system/assets/tokens.json` |
| `type-display` | `serif 400 64px/68px ls -0.015em` | `agents/skills/noir-design-system/assets/tokens.json` |
| `type-code` | `mono 400 13px/1.6 ls 0` | `agents/skills/noir-design-system/assets/tokens.json` |

## Spacing

4px base, generous steps. Gutter and section padding shrink on narrow viewports (20px and 56px under 600px).

| Token | Value | Source |
| --- | --- | --- |
| `space-1` | `4px` | `agents/skills/noir-design-system/assets/tokens.json` |
| `space-2` | `8px` | `agents/skills/noir-design-system/assets/tokens.json` |
| `space-3` | `16px` | `agents/skills/noir-design-system/assets/tokens.json` |
| `space-4` | `24px` | `agents/skills/noir-design-system/assets/tokens.json` |
| `space-5` | `32px` | `agents/skills/noir-design-system/assets/tokens.json` |
| `space-6` | `48px` | `agents/skills/noir-design-system/assets/tokens.json` |
| `space-7` | `64px` | `agents/skills/noir-design-system/assets/tokens.json` |
| `space-8` | `96px` | `agents/skills/noir-design-system/assets/tokens.json` |
| `gutter` | `56px` | `agents/skills/noir-design-system/assets/tokens.json` |
| `section-pad` | `96px` | `agents/skills/noir-design-system/assets/tokens.json` |
| `control-height` | `40px` | `agents/skills/noir-design-system/assets/tokens.json` |
| `control-padding-x` | `20px` | `agents/skills/noir-design-system/assets/tokens.json` |

## Radius and borders

Only 2px and 4px radii; anything rounder breaks the print feel. Hairline rules do the work boxes do elsewhere.

| Token | Value | Source |
| --- | --- | --- |
| `radius-xs` | `2px` | `agents/skills/noir-design-system/assets/tokens.json` |
| `radius-sm` | `4px` | `agents/skills/noir-design-system/assets/tokens.json` |
| `radius-pill` | `999px` | `agents/skills/noir-design-system/assets/tokens.json` |
| `border-hairline` | `1px` | `agents/skills/noir-design-system/assets/tokens.json` |
| `border-focus` | `2px` | `agents/skills/noir-design-system/assets/tokens.json` |
| `border-accent` | `3px` | `agents/skills/noir-design-system/assets/tokens.json` |

## Shadows and elevation

Level 0 page: `base` with a hairline grid. Level 1: `surface` with a 1px top rule in `subtle`, no side borders. Level 2 overlay: `overlay` fill, 1px `muted` border, 4px radius and this shadow. Shadows appear only on floating layers.

| Token | Value | Source |
| --- | --- | --- |
| `shadow-level-2` | `0px 28px 40px -24px rgba(2, 1, 6, 0.9)` | `agents/skills/noir-design-system/assets/tokens.json` |

## Component rules

- Controls are 40px high with 2px radius; buttons use 20px horizontal padding, inputs 12px, font sans 14px/500, letter-spacing .02em.
- Primary button: `rose` bg, `base` text, hover `#f1b2b0`. Secondary: `overlay` bg, `text`, 1px `muted` border (hover `selection` bg, `subtle` border). Ghost: transparent, hover `overlay`. Danger: transparent, `love` text and border, hover `love` bg with `base` text. Disabled: opacity .45. Pressed: translateY(1px).
- Focus ring: 2px iris outline, offset 2px (inputs: offset 1px, border iris). Always visible from the keyboard.
- Input: `surface` bg, 1px `muted` border, `subtle` placeholder, invalid border `love` with an icon and message.
- Badge: transparent, bottom hairline in the status color, 12px sans, with a dot (circle ok, square info/error, diamond warning).
- Card: no fill, 2px `text` top rule, serif 28px heading, `subtle` body. Panels use a 1px `subtle` top rule.
- Table: hairline row rules, `subtle` 12px headers, hover `surface`, selected row `selection` with a 3px inset `rose` edge.
- Tabs: `subtle` labels, selected `text` with a 2px `rose` underline.
- Toast: `overlay` bg, 1px `border`, 3px left edge `green` (success) or `love` (error), 4px radius.
- Code block and terminal: `crust` bg, 1px `border`, 4px radius, 13px mono.
- Icons: Phosphor on web, Nerd Font glyphs in terminals, never both on one surface. See the skill reference `icons.md`.
