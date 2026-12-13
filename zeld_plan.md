# Zeld OS — Temel Mimari ve Yol Haritası

Zeld: Rust ile sıfırdan yazılmış, **tamamen özgün** mikroçekirdekli, x86_64/UEFI, önce Linux (ELF) sonra Windows (PE/Win32) uygulamalarını çalıştırabilen bir işletim sistemi. Tasarım, kod, test ve kurulum deneyimini Antigravity içindeki ajan ekibi (**Orchestrator Neon 4**) üretir.

## Kullanıcının Gözden Geçirmesi Gerekenler

> [!WARNING]
> **Gerçekçilik:** "Her bilgisayarda driver sorunu yok" ve "tam Windows uyumluluğu" yıllar süren hedefler. Plan bunları kademeli **ölçülebilir kapılara** böler: önce sanal makinelerde (virtio vb.) kusursuz, sonra seçilmiş gerçek donanım listesi.

> [!IMPORTANT]
> **Özgünlük kuralı:** Çekirdek, sürücüler, uyumluluk katmanları ve masaüstü bizim kodumuz. Başka OS'lerin kodu kopyalanmaz/fork edilmez. Sadece izinli lisanslı (MIT/Apache) genel amaçlı Rust crate'leri (ör. `uefi`, `x86_64`, `bitflags`) kullanılır; hepsi `deny.toml` ile denetlenir.

> [!NOTE]
> **"AI slop olmaması" kuralı:** Her ajan çıktısı derlenmeli, `clippy -D warnings` geçmeli, test içermeli, QEMU'da otomatik boot testi geçmeli. Testi olmayan kod birleştirilmez.

## Kararlar
1. **Lisans:** Açık kaynak — MIT OR Apache-2.0 (çift lisans, Rust ekosistemi standardı).
2. **Masaüstü:** Windows'a *benzer* kullanım düzeni (alt görev çubuğu, başlat menüsü, pencere düğmeleri sağ üstte, dosya gezgini) — ancak simgeler, logo, yazı tipi, renkler ve tüm görseller özgün çizilir; Microsoft varlıkları/ticari markaları kullanılmaz.

---

## Mimari

```mermaid
flowchart TD
  FW["UEFI Firmware"] --> BL["zeld-boot (Rust UEFI bootloader)"]
  BL --> K["zeld-kernel (mikroçekirdek: bellek, zamanlayıcı, IPC, yetenekler)"]
  K --> DRV["Kullanıcı alanı sürücüleri (virtio, AHCI/NVMe, PS/2, USB-HID, GOP framebuffer)"]
  K --> SRV["Sistem servisleri (VFS, ağ, init, paket)"]
  SRV --> LX["linux-abi: ELF yükleyici + Linux syscall çevirisi"]
  SRV --> WN["win-abi: PE yükleyici + NT syscall/Win32 DLL'leri (Rust)"]
  SRV --> GUI["zeld-compositor + masaüstü kabuğu"]
  INST["zeld-installer (otonom, sorusuz)"] --> SRV
```

**Temel kararlar**
- **Mikroçekirdek + kullanıcı alanında sürücüler:** Bir sürücü çökerse sistem çökmez, yeniden başlatılır. "Driver problemi olmayan" hedefinin mimari karşılığı bu.
- **Yetenek tabanlı (capability) güvenlik**, asenkron IPC (paylaşımlı bellek halkaları).
- **Performans:** SMP, CPU başına zamanlayıcı kuyrukları, sıfır kopyalı IPC, `no_std` + LTO + `opt-level=3`.

## Depo Yapısı (`c:\Users\devra\Desktop\zeld`)

```
zeld/
├─ Cargo.toml                 # workspace
├─ rust-toolchain.toml        # sabit nightly
├─ deny.toml                  # lisans/özgünlük denetimi
├─ xtask/                     # build, image, qemu-run, test komutları
├─ boot/                      # zeld-boot (UEFI)
├─ kernel/                    # zeld-kernel
├─ libs/ zeld-abi, zeld-ipc, zeld-alloc
├─ drivers/ virtio-blk, virtio-net, virtio-gpu, ahci, nvme, ps2, xhci, hid
├─ services/ init, vfs, zfs-lite(ZeldFS), net, pkg
├─ compat/ linux-abi, win-abi
├─ desktop/ compositor, shell, apps
├─ installer/                 # otonom kurulum
└─ ci/ vm-matrix (QEMU, VirtualBox, VMware, Hyper-V)
```

## Aşamalar (her biri bir kapı testiyle biter)

| # | Aşama | Çıktı | Kapı testi |
|---|---|---|---|
| 0 | Altyapı | workspace, xtask, CI, deny | `cargo xtask build` yeşil |
| 1 | Boot | UEFI bootloader, framebuffer'da "Zeld" logosu | 4 sanal makinede boot |
| 2 | Çekirdek çekirdeği | GDT/IDT, paging, heap, APIC, SMP, zamanlayıcı | stres testi, panik yok |
| 3 | IPC + kullanıcı alanı | süreçler, yetenekler, init | ring3'te 100 süreç |
| 4 | Sürücüler v1 | virtio-blk/net/gpu, AHCI, NVMe, PS/2, xHCI-HID | disk okuma/yazma, ağ ping |
| 5 | Dosya sistemi | VFS + ZeldFS + FAT32 (ESP) | fsck + çökme testi |
| 6 | linux-abi | statik ELF → dinamik ELF (glibc/musl) | busybox, python, gcc çalışır |
| 7 | GUI | compositor, pencere yönetimi, kabuk | compositor 60 FPS, pencere sürükleme ve shell smoke gate |
| 8 | Otonom installer | donanım tespiti → otomatik bölümleme → kurulum → masaüstü, **sıfır soru** | Bochs plan + 512 B write/verify/restore; destructive GPT/FAT32/ZeldFS install pending |
| 9 | win-abi | PE32/PE32+ parser + section mapper, ntdll/kernel32/user32/gdi32 ABI smoke | `ZELD_STAGE9_PE_OK` + `ZELD_STAGE9_LOADER_OK` + `ZELD_STAGE9_WINABI_OK` |
| 10 | Gerçek donanım | PCI matrix, AHCI HBA probe, NVMe admin queue, xHCI reset/capability, ardından gerçek I/O ve cihaz matrix | `ZELD_STAGE10_HW_OK` + `AHCI_SCAN` + `NVME_SCAN` + `XHCI_SCAN`; gerçek laptop/desktop boot bekliyor |

**Otonom installer kuralları (sorusuz):** dil/klavye UEFI ve donanım bilgisinden tahmin edilir; boş disk varsa en büyüğü seçilir, diğer OS varsa **asla silinmez**, boş alan yoksa kurulum durur ve güvenli moda düşer; kullanıcı adı ve parola masaüstünde ilk açılışta ayarlanır.

## Ajan Ekibi (Orchestrator Neon 4)

```mermaid
flowchart LR
  O["Orchestrator Neon 4 (koordinatör)"] --> A["Çekirdek ajanı"]
  O --> B["Sürücü ajanı"]
  O --> C["Uyumluluk ajanı"]
  O --> D["GUI/Installer ajanı"]
  O --> Q["QA/İnceleme ajanı: build + clippy + VM testleri"]
```
Pratikte bu ekip Antigravity'deki `/teamwork` ya da alt ajanlarla çalıştırılır. Q ajanı onay vermeden hiçbir değişiklik birleştirilmez.

## Doğrulama Planı

### Otomatik
- `cargo xtask check` → fmt, clippy `-D warnings`, `cargo deny`, birim testleri
- `cargo xtask qemu-test` → başsız QEMU boot, seri porttan `ZELD_OK` beklenir
- `cargo xtask vm-matrix` → VirtualBox (`VBoxManage`), VMware (`vmrun`), Hyper-V (PowerShell) üzerinde ISO boot + katılımsız kurulum + ekran görüntüsü

### Manuel
- Her aşama sonunda ISO'yu kendi sanal makinende açıp boot/masaüstünü kontrol etmen.

## İlk Uygulama Adımı (onaydan sonra)
Aşama 0 + 1: workspace iskeleti, xtask, UEFI bootloader ve QEMU'da framebuffer'a logo çizen ilk boot.
