# Product

<!-- impeccable:product-schema 1 -->

## Platform

native

## Stack

bare-metal Rust x86_64 microkernel; GOP framebuffer; PS/2 input; dirty-rect software compositor.

## Users

Windows 11 kullanıcıları; masaüstünde dosya, terminal ve sistem uygulamalarını beklenen Windows benzeri kontrollerle kullanmak isteyen kullanıcılar.

## Product Purpose

Zeld OS'u Windows 11 kullanıcılarına tanıdık, hızlı ve tutarlı bir masaüstü deneyimiyle sunmak.

## Positioning

Masaüstü etkileşimleri Windows 11'e benzer yapıda; gerçek OS kernel, dosya sistemi ve kullanıcı alanı desteği Zeld'e özgü.

## Operating Context

1280x720 ve daha büyük framebuffer, PS/2 mouse/keyboard, taskbar, Start menu, pencere sürükleme/minimize/close, Terminal, Dosya Gezgini, Sistem Monitörü.

## Capabilities and Constraints

- Mevcut uygulamalar: Terminal, Dosya Gezgini, Sistem Monitörü, Hakkında.
- Windows 11 benzeri bottom-centered taskbar ve centered Start menu binding commitment.
- Masaüstü çizimi software backbuffer + dirty rect.
- Mouse/keyboard hardware behavior must remain responsive.

## Brand Commitments

- Windows 11 benzeri yakınlık, owned branding değil.
- Cherry OS referansından hafif ürün adı renk dili kullanılabilir.
- Neon Bloom görsel dünyası kaldırılacak.

## Evidence on Hand

- `kernel/src/ui/desktop.rs`
- `kernel/src/ui/canvas.rs`
- `kernel/src/drivers/ps2.rs`
- Bochs 1280x720 framebuffer boot

## Product Principles

- Familiar Windows affordances before decoration.
- Fast, predictable, low-lag interaction.
- Real product states, not placeholder UI.
- High contrast and clear text hierarchy.

## Accessibility & Inclusion

- Keyboard and mouse controls remain usable.
- Text and icon controls need clear contrast.
