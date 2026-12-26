# ManagerAssistant

Plan: [ManagerAssistant-Plan.md](ManagerAssistant-Plan.md). Yazılı veya sesli Türkçe komutu masaüstünde adım adım uygular; her model önerisi uygulanmadan önce yerelde doğrulanır.

- **Otonom görev** — Yerel modelle çalışır (en fazla 12 adım, 180 sn). Hedef pencere otomatik seçilir; yükseltilmiş pencereler ve parola alanları kapsam dışıdır. Ajan aradığı bilgiyi açık pencerelerde kendisi arar; metin vermeyen pencerenin görüntüsünü yerel modele okutur (görüntü okuyabilen model gerekir, görüntü buluta gönderilmez).
- **Müdahale** — Fareyi oynatmak, bir tuşa basmak veya bas-konuş görevi duraklatır. Ek talimat ya da ajanın sorusuna yanıt yazılıp Enter ile sürdürülür; 10 dakika içinde sürdürülmeyen görev düşer. Durdurma kısayolu görevi bitirir.
- **Bulut (OpenAI, DeepSeek)** — Salt okunur, önizlemeli tek adım. `MA_ALLOW_CLOUD_AGENT=1` bulutta otonom görevi açar; her adımda ekran içeriği, ajan pencereleri taradığında da açık pencerelerin metin özeti sağlayıcıya gittiği için yalnızca sentetik verili test ortamında kullanılmalıdır.

## Yapı

| Yol | İçerik |
|---|---|
| `src/` | React + TypeScript arayüzü (profil, pencere seçimi, gözlem, öneri) |
| `src-tauri/src/engine.rs` | Pencereler, gözlemler, tek aktif görev, ajan döngüsü, duraklatma/sürdürme ve iptal |
| `src-tauri/src/agent.rs` | Ajan prompt'u, adım şeması ve adımların yerel doğrulaması |
| `src-tauri/src/speech/` | Bas-konuş: mikrofon kaydı ve yerel Türkçe transkripsiyon (whisper.cpp) |
| `src-tauri/src/platform/` | windows-rs UI Automation gözlemi ve SendInput girişi, ayrı COM MTA iş parçacığı |
| `src-tauri/src/observation.rs` | Hedef listesi, parola alanı çıkarma, metin temizleme ve sınırlar |
| `src-tauri/src/policy.rs` | Adım doğrulama (alıntı hedefte birebir geçmeli), adres kuralları |
| `src-tauri/src/providers/` | LM Studio (Chat Completions + json_schema), OpenAI (Responses API), DeepSeek (Chat Completions + json_object) |
| `tools/fake-error-window.ps1` | Sentetik hata penceresi (`-WithInjection` ile sahte ekran talimatı) |

## Çalıştırma

```powershell
npm install
npm run tauri dev
```

Anahtarlar şimdilik ortam değişkeninden okunur ve arayüze dönmez: `OPENAI_API_KEY`, `DEEPSEEK_API_KEY`, isteğe bağlı `LMSTUDIO_API_KEY`. DPAPI deposuna taşınması planlı.

## Testler

```powershell
cd src-tauri; cargo test
```

Canlı sağlayıcı testi (varsayılan olarak atlanır):

```powershell
cd src-tauri; $env:MA_LIVE_PROFILE='lm_studio'; $env:MA_LIVE_MODEL='<model-id>'; cargo test live_ -- --ignored --nocapture
```

## Bilinen kısıt

Smart App Control enforce modundaysa cargo'nun derlediği imzasız build script'leri ve uygulama exe'si engellenir (`os error 4551`, CodeIntegrity olay 3033/3077).
