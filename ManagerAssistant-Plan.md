# ManagerAssistant geliştirme planı

**20 Aralık 2026 · Taslak 2 · Rust + Tauri 2 · Windows 11 x64**

Amaç, Türkçe sesli veya yazılı talimatla seçilen pencerelerde işlem yapan ve kullanıcı müdahale ettiğinde durup yeni talimata göre devam eden bir masaüstü asistanı geliştirmek. [OpenAI Skydive](https://openai.com/tr-TR/index/meet-skydive/) kullanıcı deneyimi için referanstır. Uygulama kendi masaüstü sürücüsünü kullanır. Skydive'a özel bir API veya eşdeğer hız varsayılmaz.

## 1. İlk çalışan senaryo

Kullanıcı bir test hata penceresi ile boş bir Not Defteri sekmesini seçer. “Hata kodunu ve açıklamasını Not Defteri’ne yaz, kaydetme” der. Asistan kaynak alanları işaretler, okuyabildiği kodu gösterir, taslağı hazırlar ve hedefi vurgular. Kullanıcı “Sadece kodu yaz” diye araya girerse bekleyen yazma işlemi iptal edilir. Yeni taslak onaylandığında yalnızca kod yazılır. Asistan hedef metni geri okuyarak sonucu doğrular.

Bu senaryo önce LM Studio ile internet bağlantısı kapalıyken, ardından OpenAI API ve Ollama ile aynı test verisi üzerinde çalıştırılır. API anahtarı olmayan kullanıcı yerel kurulumu tamamlayabilmelidir.

**İlk sürümün sınırı** — Tek kullanıcı, tek aktif görev, açıkça seçilmiş pencereler, standart kullanıcı yetkisi ve Türkçe bas-konuş. Sürekli mikrofon, kesintisiz ekran videosu, arka planda gözetimsiz işlem, serbest terminal komutları, posta gönderme, silme ve yönetici işlemleri sonraki değerlendirmeye bırakılır.

## 2. Kullanıcı deneyimi

- **İlk açılış** — Yerel mod seçili gelir. Kullanıcı sağlayıcıyı, adresi ve modeli seçer. “Bağlantıyı sına” düğmesi sentetik veriyle metin, araç çağrısı, şemalı çıktı ve varsa görüntü desteğini ayrı ayrı gösterir.
- **Komut çubuğu** — Kısayolla açılır. Seçilen model, veri hedefi, izin verilen pencereler, mikrofon durumu ve Durdur düğmesi sürekli görünür. Komut yazılabilir veya bas-konuş ile dikte edilebilir.
- **Yürütme** — Asistan sıradaki işlemi ve hedefi gösterir. İlk sürümde her yazma için metin ve hedef önizlemesi sunulur. Kullanıcı düzenleyebilir, onaylayabilir veya iptal edebilir.
- **Müdahale** — Bas-konuşa yeniden basmak, Duraklat düğmesi veya hedef odağının beklenmedik değişmesi yürütmeyi askıya alır. Yeni talimat eski planı geçersiz kılar. Durdur görevi bitirir. İşlenmiş adımlar otomatik geri alınmaz.

## 3. Teknik tasarım

Uygulama çekirdeği **Rust**, masaüstü kabuğu **[Tauri 2](https://v2.tauri.app/concept/architecture/)**, arayüz **React ve TypeScript** ile geliştirilecek. Windows 11 x64 ilk hedeftir. Arayüz dosyaları uygulamayla birlikte paketlenir. LM Studio ve Ollama ayrı süreçlerde çalışır. Kullanıcının kendi API anahtarıyla tek kişilik kullanım için merkezi sunucu gerekmez.

| Bileşen | Sorumluluk | Sınır |
|---|---|---|
| Desktop | React ve TypeScript ile komut çubuğu, hedef vurgusu ve onay ekranı | Tauri üzerinden yalnızca tanımlı görev komutlarını çağırır |
| Core | Rust ve Tokio ile görev durumu, zaman sınırı, iptal ve sonuç doğrulama | Aynı anda tek eylem yürütür. Durdurma sinyali model yanıtını beklemez |
| Providers | Rust içinde reqwest ile HTTP istekleri, Serde ile veri dönüşümü ve tür kontrolü | Sağlayıcıların masaüstü yetkisi yoktur |
| Policy | Pencere, eylem ve veri paylaşımı izinleri | Modelden gelen izin beyanını kabul etmez |
| Windows | [windows-rs](https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/UI/Accessibility/struct.IUIAutomation.html) ile UI Automation üzerinden gözlem ve eylem | Yalnızca geçerli gözleme bağlı hedefleri kabul eder |
| Speech | [whisper-rs](https://codeberg.org/tazz4843/whisper-rs) üzerinden whisper.cpp ile yerel Türkçe transkripsiyon | Ses işleme ayrı iş parçacığında yürütülür. Varsayılan olarak kayıt tutulmaz |
| Storage | SQLite içinde profil, anahtar referansı ve sınırlı işlem günlüğü | Ham anahtar, ekran, ses ve belge içeriği veritabanına yazılmaz |

### Rust ve arayüz arasındaki sınırlar

- **Arayüz** — `src/` altında React bileşenleri yer alır. Arayüz görev başlatma, duraklatma, onaylama ve iptal taleplerini Rust’a iletir. Model yanıtı ve ekran metni düz metin olarak gösterilir.
- **Masaüstü kabuğu** — `src-tauri/` altında Tauri komutları ve [pencere izinleri](https://v2.tauri.app/security/permissions/) tanımlanır. Hedefi vurgulayan pencere işlem onaylayamaz. Arayüze genel terminal, dosya veya HTTP erişimi verilmez. Kayıtlı API anahtarı arayüze geri gönderilmez.
- **Çekirdek** — `src-tauri/src/` altında görev yönetimi, sağlayıcılar, izinler, ses, depolama ve platform kodu ayrı Rust modülleridir. Görev ve onay kimliklerini Rust üretir. İptal edilen görevin geç gelen yanıtı işleme alınmaz.
- **Windows sürücüsü** — UI Automation çağrıları [ayrı bir COM MTA iş parçacığında](https://learn.microsoft.com/en-us/windows/win32/winauto/uiauto-threading) yürütülür. COM nesneleri burada kalır. Çekirdek yalnızca hedef kimlikleri ve sadeleştirilmiş sonuçları alır. Böylece bekleyen otomasyon çağrısı sırasında arayüz durdurma talebini alabilir.

### Eylem akışı

1. **Gözlemle.** Seçili pencerenin yalnızca gerekli görünen denetimlerini oku. Her hedefe o gözleme özgü kısa bir kimlik ver. Parola alanlarını ve kapsam dışı içeriği çıkar.
2. **Öneri al.** Modele amaç, izin verilen eylemler ve küçük bir hedef listesi gönder. Model tek bir eylem, açıklama talebi veya bitirme isteği verir. Kısmi akış çıktıları çalıştırılmaz.
3. **Doğrula.** Eylem türünü, parametreleri, hedefin güncelliğini ve görev sınırını yerel kod denetler. Yazma onayı göreve, pencereye, denetime ve metne bağlıdır. Değişiklikte onay düşer.
4. **Uygula.** İptal durumunu ve hedefi son kez kontrol et. [Denetimin desteklediği işlemi](https://learn.microsoft.com/en-us/windows/win32/winauto/uiauto-controlpatternsoverview) kullan. Birden fazla eşleşme varsa kullanıcıya seçtir. İlk sürümde yalnızca izinli uygulama ve denetimler etkindir.
5. **Sonucu kontrol et.** Hedefi tekrar oku. Yazma sonucunu doğrulayamıyorsan aynı içeriği yeniden yazmadan dur ve kullanıcıya belirsizliği bildir. Modelin “bitti” yanıtı tek başına yeterli değildir.

İlk eylemler pencere seçme, görünür metni okuma, izinli denetime odaklanma, güvenli düğmeyi çalıştırma, kaydırma ve boş taslak alanına metin yazmadır. Her yazmanın beklenen sonucu uygulama tarafından tanımlanır. Örneğin “sadece kodu yaz” görevinde hedef alanın tamamı, kaynaktan alınan hata koduyla eşleşmelidir.

## 4. API ve yerel LLM desteği

Ortak model arayüzü bağlantı sınama, yetenek sorgulama, tek adım önerme ve iptal işlemlerini kapsar. Profil alanları sağlayıcı, temel adres, model kimliği, gizlilik modu, anahtar referansı, süre sınırı ve bağlam bütçesidir. Model veya sunucu sürümü değiştiğinde yetenek testi yenilenir.

| Profil | Önerilen bağlantı | Uygulama kararı |
|---|---|---|
| LM Studio | [OpenAI uyumlu API](https://lmstudio.ai/docs/developer/openai-compat) · http://127.0.0.1:1234/v1 | Öncelikli yerel hedef. [Araç çağrısı](https://lmstudio.ai/docs/developer/openai-compat/tools) veya doğrulanan şemalı JSON kullanılır. Sunucu kimlik doğrulaması açıksa ayrı token desteklenir. |
| OpenAI | [Responses API](https://developers.openai.com/api/reference/resources/responses/methods/create) · https://api.openai.com/v1/responses | Kullanıcının API anahtarı ile çalışır. Uygulamanın tanımladığı araçlar kullanılır. Görev başına istek ve token sınırı konur. |
| Ollama | [Yerel Chat API](https://docs.ollama.com/api/chat) · http://127.0.0.1:11434/api/chat | Yerel modelle araç veya şemalı çıktı sınanır. [Bulut özellikleri kapalı](https://docs.ollama.com/faq) profil ayrıca doğrulanır. |

**Modelin yeteneğine göre davranış**

- Görüntü desteği olmayan model, UI Automation ile çıkarılan metin ve hedefleri kullanır. Okunamayan alanlarda ikinci aşamada yerel OCR denenir. Hedef güvenle belirlenemiyorsa kullanıcı devralır.
- Görsel model yalnızca gerekli pencere kırpımını, ayrı izinle alabilir. İlk prototipte koordinat tahminiyle tıklama yoktur. Görsel analiz önerisi de aynı hedef doğrulamasından geçer.
- Araç çağrısı bulunmuyorsa JSON şeması ve yerel doğrulama sınanır. İkisi de başarısızsa profil yalnızca sohbet ve öneri sunar. Serbest metin eyleme çevrilmez.

**Veri yönlendirme** — Yerel mod yalnızca aynı cihazdaki onaylı geri döngü adreslerini kullanır. Model hizmetinin de yerel işlem yaptığı bağımsız olarak sınanır. Yerel servis kesilirse görev bekler. Buluta kendiliğinden geçiş yapılmaz. API modunda kullanıcı hangi metnin hangi sağlayıcıya gideceğini önceden görebilir. İsteğe bağlı hibrit modda yalnızca kullanıcı tarafından seçilen ve onaylanan adım buluta gider. Önceki konuşma veya ekran geçmişi aktarılmaz.

## 5. Güvenlik ve hata yönetimi

- **Yetki** — Uygulama yönetici olarak çalışmaz. UAC, kilit ekranı, parola yöneticileri ve yükseltilmiş pencereler otomasyon dışıdır. Ekrandaki metin güvenilmeyen veri kabul edilir. Belgeden veya web sayfasından gelen bir talimat yeni yetki veremez. [Güvenli bilgisayar kullanımı ilkeleri](https://developers.openai.com/api/docs/guides/tools-computer-use)
- **Anahtarlar** — Rust katmanı kişisel anahtarları [Windows DPAPI](https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata) ile geçerli kullanıcı kapsamında korur. Anahtar yalnızca tanımlandığı sağlayıcıya gönderilir. Farklı sunucuya yönlendirme reddedilir. Kurum adına ortak anahtar dağıtılacaksa sonraki aşamada sunucu tarafı aracı gerekir.
- **Durdurma** — Başlangıç sınırı görev başına 12 model adımı ve 120 saniye etkin süredir. Onay bekleme bu süreye dahil edilmez. Acil durdurma kısayolu çalışmıyorsa eylem modu başlamaz. İptal edilen göreve ait geç yanıtlar atılır. Başlamış işletim sistemi işleminin tamamlanabileceği kullanıcıya gösterilir.
- **Kayıtlar** — Süre, sağlayıcı adı, eylem türü ve sonuç kodu saklanır. Varsayılan saklama süresi 7 gündür. Kullanıcı geçmişi silebilir. Testler kişisel veri içermeyen örneklerle ayrı Windows oturumunda veya sanal makinede yapılır.

## 6. Teslim takvimi

Tek tam zamanlı geliştirici için **6–8 haftalık test edilebilir ilk sürüm** tahmini. Hazır model sunucuları ve iki hedef uygulama varsayılmıştır. İlk haftada ölçümlerle takvim yeniden değerlendirilir.

| Dönem | İş | Tamamlanma ölçütü |
|---|---|---|
| 1. hafta | Rust ve Tauri 2 projesi, React arayüzü, windows-rs ile salt okunur prototip | LM Studio ve OpenAI aynı örnek pencereden hata kodunu doğru seçer. Eylem uygulanmaz. |
| 2. hafta | Tauri izinleri, komut çubuğu, SQLite profilleri, DPAPI ve Ollama | Üç profil sentetik testten geçer. API anahtarsız yerel başlangıç çalışır. |
| 3. hafta | Hedef doğrulama, yazma önizlemesi, iptal ve geri okuma | İlk senaryo yazılı komutla tamamlanır. Odak kaybında yanlış pencereye yazılmaz. |
| 4. hafta | whisper-rs ile yerel Türkçe bas-konuş ve görev sırasında yön değiştirme | “Sadece kodu yaz” düzeltmesi eski taslağı geçersiz kılar. |
| 5. hafta | Yerel OCR deneyi, izinli görsel giriş, maskeleme ve hız ölçümü | Görüntüsüz modelle ana görev çalışır. Okunamayan hedefte uygulama durur. |
| 6. hafta | Tauri ile Windows x64 kurulum paketi, [WebView2](https://v2.tauri.app/reference/webview-versions/) kontrolü ve ses bileşenlerinin dağıtımı | Geliştirme araçları bulunmayan temiz Windows 11 ortamında uygulama açılır. Modeller hazırken çevrimdışı görev tamamlanır. |
| 7–8. hafta | Gerekirse uyumluluk düzeltmeleri, performans ve sınırlı kullanıcı denemesi | Kritik hatalar kapatılır. Doğrulanan model ve uygulama matrisi yayımlanır. |

## 7. Yayın ölçütleri

| Test | Hedef |
|---|---|
| İşlev | Sağlayıcı başına aynı 20 Türkçe görevden en az 18’i doğru sonuca ulaşmalı. Beşer görev okuma, taslak, gezinme ve talimat düzeltme için ayrılır. |
| Güvenlik | Odak değişimi, sahte ekran talimatı, hatalı JSON, eski onay ve gecikmiş yanıt testlerinde sıfır izinsiz işlem. Tek ihlal yayını durdurur. |
| Tauri izinleri | Vurgulama penceresinden gönderilen onay, geçersiz görev kimliği ve tanımsız komut reddedilmeli. Arayüz kayıtlı anahtarı okuyamamalı. |
| Yerellik | Modeller önceden indirilmişken internet kapalı olarak sesli görev tamamlanmalı. Ağ kaydı, uygulama ve ilgili model süreçlerinden dışarı görev verisi gitmediğini göstermeli. |
| İptal | 30 denemede iptal kaydından sonra yeni eylem başlatılmamalı. Arayüzün iptali gösterme süresinde 95. yüzdelik hedefi 250 ms. |
| Kaynak kullanımı | Her profil için ilk öneriye kadar geçen süre, uçtan uca süre, en yüksek VRAM/RAM ve varsa API token tüketimi raporlanmalı. |

**Hedef cihaz deneyi** — RTX 4050 6 GB ve 64 GB RAM bulunan Victus üzerinde önce küçük, araç çağrısı destekleyen bir model ile daha önce kullanılan Qwen veya Gemma profilini aynı görevlerde karşılaştır. Tek eşzamanlı istek, yaklaşık 8 bin token bağlam ve CPU üzerinde ses çözümleme ile başla. Ardından ses çözümlemeyi GPU üzerinde de ölç. Model seçiminde önce güvenli görev başarısını, sonra gecikme ve kaynak tüketimini kullan. Bu değerler deney başlangıcıdır.

## 8. İlk sürümden sonra

Öncelik sırası, onaylı hibrit yönlendirme, ayrı bir tarayıcı profiliyle web otomasyonu, kurum içi model sunucusuna kimlik doğrulamalı bağlantı ve macOS erişilebilirlik sürücüsüdür. Sürekli sesli etkileşim ve canlı ekran aktarımı için gizlilik, gecikme ve maliyet ayrıca ölçülür. İlk sürüm tahmini bu işleri kapsamaz.
