# AlpSearch

Windows Arama yerine geçen, anlık sonuç veren Rust arama başlatıcısı (Everything + PowerToys Run tarzı).
Windows Arama (~440 MB RAM, yavaş, Bing karışık) yerine bellek içi dizin kullanır.

## Özellikler
- **Dizin**
  - *Yönetici modu (hızlı):* her sabit NTFS biriminin MFT'si `FSCTL_ENUM_USN_DATA` ile okunur (birim başına iş parçacığı), USN günlüğü (`FSCTL_READ_USN_JOURNAL`, ~1 sn) ile canlı tutulur.
  - *Standart mod (yönetici gerekmez):* paralel dizin yürüyüşü + kullanıcı profilinde `ReadDirectoryChangesW` ile canlı izleme.
  - Anlık görüntü `%LOCALAPPDATA%\AlpSearch\index.bin` (zstd) -> açılış anında hazır, yönetici modunda yalnızca günlük farkı okunur.
  - Dışlamalar: klasörler + ad desenleri (`node_modules`, `$Recycle.Bin`, `System Volume Information` ...).
- **Sonuçlar:** hesap makinesi > uygulamalar (Başlat menüsü, Store/UWP, Türkçe Ayarlar kısayolları, sistem araçları) > klasör/dosyalar. Sık kullanılanlar (frecency) öne çıkar (`history.json`).
- **Sorgu sözdizimi:** boşlukla ayrılmış tüm terimler eşleşmeli; büyük/küçük harf ve Türkçe karakter duyarsız (`calisma` = `Çalışma`); `ext:pdf`, `ext:jpg;png`, `klasör:`, `dosya:`; `\` içeren terim tam yolda aranır (`belgeler\rapor`); az sonuç varsa bulanık (fuzzy) eşleme.
- **Arayüz:** `Alt+Space` (ayarlanabilir) ve `Win+S` devralma (düşük seviye klavye kancası; Başlat menüsü açılmaz). Pencere gizlenir/gösterilir, yok edilmez (anlık açılış). Koyu tema, yuvarlak köşe, Per-Monitor DPI v2.
- **Klavye:** Yukarı/Aşağı, `Enter` aç, `Ctrl+Enter` klasörde göster, `Ctrl+Shift+Enter` yönetici olarak çalıştır, `Ctrl+C` yolu kopyala, `Alt+Enter` özellikler, `Esc`/odak kaybı gizler.
- Yönetici modundayken bile açılan programlar **yükseltilmeden** başlatılır (`shell_execute_unelevated`).
- Tepsi menüsü: Ara, Win+S devral, Yönetici modu, Hariç tutulan klasörler, Dizini yeniden oluştur, Başlangıçta çalıştır, WSearch kapat (isteğe bağlı, varsayılan KAPALI, geri alınabilir), Güncellemeleri denetle, Çıkış.

## Komut satırı
```
AlpSearch.exe --background        arka planda başlat (tepsi)
AlpSearch.exe --index-test [C:]   dizin kur, öğe sayısı/süre/bellek yaz
AlpSearch.exe --query "metin"     ilk 20 sonucu ve süreyi yaz
AlpSearch.exe --install           başlangıçta çalıştır (HKCU Run; yönetici modunda görev zamanlayıcı)
AlpSearch.exe --uninstall         başlangıç kaydını kaldır
AlpSearch.exe --version
```
GUI uygulaması olduğu için konsol çıktısı üst konsola bağlanır (`... | more` veya `Start-Process -RedirectStandardOutput`).

## Yönetici modu
Tepsi > "Yönetici modu (NTFS hızlı dizin)": bir kez UAC onayı ile "AlpSearch" oturum açma görevi (en yüksek yetki) kurulur; sonraki açılışlarda UAC sorulmaz.

## Ayarlar (`%LOCALAPPDATA%\AlpSearch\settings.json`)
`hotkey`, `win_s`, `admin_mode`, `autostart`, `mica`, `exclude_folders`, `exclude_patterns`, `wsearch_disabled`. Değişiklikten sonra tepsiden "Dizini yeniden oluştur".

## Derleme
```
.\build.ps1            # cargo build --release -> AlpSearch.exe
.\build.ps1 -Version 1.0.1
```
Ortak kütüphane: `..\AlpEcosystem\Shared\alp_common_rs` (güncelleme, günlük, tepsi, tek örnek, yükseltme yardımcıları).
Günlükler: `%LOCALAPPDATA%\AlpEcosystem\logs\AlpSearch\app.log`.
