# altf10

Masaüstün için anında tekrar. altf10 ekranının ve seslerin son birkaç dakikasını hazır tutar; kısayola basınca klip olarak kaydeder.

[English](README.md)

## Özellikler

- **Anında tekrar:** son 1-180 dakikayı bellekte ya da diskte tutar. `Ctrl+Alt+F10` ile kaydeder.
- **Az kaynak:** ekran kartındaki video sıkıştırıcıyı kullanır (NVIDIA, AMD ya da Intel). İki ekran kartlı Windows laptoplarda güçlü olanı seçer.
- **Ayrı ses kanalları:** her ses çıkışı ve mikrofon ayrı kanaldır. İzlerken ya da MP4'e aktarırken tek tek açıp kapatabilir, seslerini ayarlayabilirsin.
- **Aranabilir konuşma:** klipleri [whisper.cpp](https://github.com/ggml-org/whisper.cpp) ile kendi bilgisayarında yazıya döker. Satıra tıklayınca o ana atlar.
- **Şifreli pano geçmişi (başta kapalı):** yazı, link, resim ve dosyalar. `Ctrl+Alt+V` ile açılır, şifreyle korunur.
- **Türkçe ve İngilizce:** ilk açılışta Windows'un dilini seçer, Ayarlar'dan değişir.

## Windows'a kurulum

1. [Releases](https://github.com/omersrnone/altf10/releases/latest) sayfasından zip'i indir, yazma iznin olan bir klasöre çıkar.
2. `altf10.exe`'yi çalıştır. Tepside simgesi çıkar ve kayıt başlar.
3. Kliplerin ve ayarlar için tepsi simgesine tıkla.

64 bit Windows 10 ya da 11 ve donanımsal H.264 ya da H.265 sıkıştırıcısı olan bir ekran kartı gerekir. Program imzalı olmadığı için Windows SmartScreen uyarı gösterebilir.

altf10 altı saatte bir GitHub'da yeni sürüm var mı diye bakar ve arka planda indirir. Yeni sürüm altf10 bir daha açılınca kurulur; beklemek istemezsen tepsi menüsünden **Güncelle ve yeniden başlat**'a bas. Ayarlar'dan kapatabilirsin.

Elle güncellemek için altf10'u tepsiden kapat, yeni zip'i eski klasörün üstüne çıkar. Ayarların, günlük ve pano kasası `altf10.exe`'nin yanında durur, zip'in içinde yoktur.

## Linux ve macOS (deneysel)

Bu paketler otomatik testlerden geçiyor ama henüz kimse gerçek bir bilgisayarda bunlarla ekran kaydetmedi. Kendilerini güncellemezler. Bir şey bozulursa `log.txt` ile birlikte [bildir](https://github.com/omersrnone/altf10/issues). Ayarlar ve günlük kullanıcının ayar klasöründe durur: Linux'ta `~/.config/altf10`.

**Linux (x64, Ubuntu 24.04, Debian 13 ya da yenisi):** `linux-x64-experimental.tar.gz` dosyasını indir, GStreamer'ı kur, `altf10`'u çalıştır. Öteki dağıtımlarda aynı paketlerin karşılıkları gerekir.

```bash
sudo apt install gstreamer1.0-plugins-{base,good,bad,ugly} gstreamer1.0-{libav,pulseaudio,pipewire,x}
```

Wayland'da programlar genel kısayol tanımlayamaz. Sistem ayarlarından bir kısayola `altf10 save` komutunu ver.

**macOS (13 ya da yenisi, Apple işlemcili):** `macos-arm64-experimental.zip` dosyasını indir, `altf10.app`'i Uygulamalar'a taşı ve aç. Apple geliştirici hesabıyla imzalı olmadığı için macOS ilk açılışta engeller. Sistem Ayarları > Gizlilik ve Güvenlik > Yine de Aç ile izin ver, sonra Ekran Kaydı ve Mikrofon izinlerini aç.

## Gizlilik

Klipler, metinler ve pano geçmişi bilgisayarından çıkmaz. altf10 yalnızca GitHub'da güncelleme aramak (kapatılabilir) ve istersen konuşma modelini indirmek (574 MB) için internete bağlanır.

Pano kasası SQLCipher veritabanıdır. Şifreyi unutursan içindekiler geri getirilemez. Açıkken, şifre yöneticilerinin gizli işaretlediği kopyalar da saklanır.

## Derleme

[Rust](https://rustup.rs) stable gerekir.

**Windows:** Visual Studio C++ derleme araçlarını ve GStreamer'ı kur. `dev.ps1` GStreamer'ı bulup cargo'yu çalıştırır.

```powershell
winget install gstreamerproject.gstreamer
.\dev.ps1 run --release
.\dev.ps1 test
```

**Linux ve macOS:** kurulacak kitaplıklar [.github/actions](.github/actions) klasöründe. Sonra doğrudan `cargo` kullan. Paketleri `package.sh` hazırlar.

## Sürüm yayınlama

`Cargo.toml` içindeki `version` değerini değiştir, `Cargo.lock` da değişsin diye bir kez derle, commitle, aynı numarayla etiket gönder. CI test eder, derler ve paketleri yayınlar.

```powershell
git tag v0.1.0
git push origin v0.1.0
```

## Üçüncü taraf yazılımlar

Windows ve macOS paketlerinde [GStreamer](https://gstreamer.freedesktop.org) kitaplıkları vardır. Lisansları `licenses` klasöründedir, macOS'ta `altf10.app/Contents/Resources` içinde.
