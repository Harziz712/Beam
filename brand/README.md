# Beam brand files

| File | Use |
| --- | --- |
| `beam-logo-original.webp` | The logo as designed (2048 px, white background) |
| `beam-logo-1024.png`, `beam-logo-512.png` | Logo with transparent corners, for docs, store listings, social |
| `favicon/` | Everything a website needs (see below) |

Colours: amber `#FDAE20`, ink `#0C1015`.

At 16 and 20 px (favicon, Windows tray) the icon uses a simplified arrow without the speed lines, which blur at that size. Everything from 24 px up is the full logo.

## Favicon: put the files in `favicon/` at the root of the website, then add to `<head>`

```html
<link rel="icon" href="/favicon.ico" sizes="any">
<link rel="icon" type="image/png" sizes="32x32" href="/favicon-32x32.png">
<link rel="icon" type="image/png" sizes="16x16" href="/favicon-16x16.png">
<link rel="apple-touch-icon" href="/apple-touch-icon.png">
<link rel="manifest" href="/site.webmanifest">
<meta name="theme-color" content="#FDAE20">
```
