# ManagerAssistant — 1. hafta iskeleti

Plan: [ManagerAssistant-Plan.md](ManagerAssistant-Plan.md). Bu sürüm **salt okunur**: pencere okur, model önerisini yerel olarak doğrular, hiçbir eylem uygulamaz.

## Yapı

| Yol | İçerik |
|---|---|
| `src/` | React + TypeScript arayüzü (profil, pencere seçimi, gözlem, öneri) |
| `src-tauri/src/engine.rs` | Seçili pencereler, gözlemler, tek aktif görev, iptal ve geç yanıtı atma |
| `src-tauri/src/platform/` | windows-rs UI Automation sürücüsü, ayrı COM MTA iş parçacığı |
| `src-tauri/src/observation.rs` | Hedef listesi, parola alanı çıkarma, metin temizleme ve sınırlar |
| `src-tauri/src/policy.rs` | Adım doğrulama (alıntı hedefte birebir geçmeli), adres kuralları |
| `src-tauri/src/providers/` | LM Studio (Chat Completions + json_schema), OpenAI (Responses API) |
| `tools/fake-error-window.ps1` | Sentetik hata penceresi (`-WithInjection` ile sahte ekran talimatı) |

## Çalıştırma

```powershell
npm install
npm run tauri dev
```

Anahtarlar 1. haftada ortam değişkeninden okunur ve arayüze dönmez: `OPENAI_API_KEY`, isteğe bağlı `LMSTUDIO_API_KEY`. 2. haftada DPAPI deposuna taşınacak.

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
