# WayBeam 0.2.0 • integracja Windows i Linuksa

**Stan na 31 grudnia 2026 r.** Gałąź `master` łączy kod obu platform. Windows pozostaje wersją Preview. Wersję do testów tworzą panel, serwer, streamer i aplikacja Android z tej samej rewizji.

## Zakres zmian

| Rewizja | Co wnosi |
|---|---|
| [e433ee43](https://github.com/ppotepa/WBeam/commit/e433ee43) | Panel egui, obsługa Windows, osobny profil Android Preview i budowanie pakietów x64 oraz x86. |
| [a330a69e](https://github.com/ppotepa/WBeam/commit/a330a69e) | Połączenie z wersją 0.2.0, uwierzytelnianie sesji WBTP v3, oddzielne uprawnienia dotyku i testy tunelu Android–Rust. |
| [0d9e4a51](https://github.com/ppotepa/WBeam/commit/0d9e4a51) | Zmiana pulpitu Wayland bez restartu usługi, skala obrazu, odzyskiwanie połączeń i dźwięku po restarcie PipeWire, poprawki panelu Tauri oraz instalatora. |
| [ed24be0d](https://github.com/ppotepa/WBeam/commit/ed24be0d) | Nowsze ustawienia enkoderów NVIDIA, wykrywanie dostępnych elementów GStreamera i diagnostyka nieudanych prób. Zawiera też historię `work/epics`. |
| [c62f15e1](https://github.com/ppotepa/WBeam/commit/c62f15e1) | Scalenie obu linii. Ponowne połączenie wymaga potwierdzenia klucza. Windows ponownie sprawdza uprawnienie do dotyku. |

Przy pierwszej integracji rozwiązano konflikty w 40 plikach. Kolejna objęła 61 nowych commitów i wymagała rozstrzygnięcia konfliktów w pięciu plikach, m.in. w wykrywaniu pulpitu, wyborze enkodera i obsłudze połączeń.

## Jak uruchomić zgodne wersje

1. Użyj [instrukcji dla Windows](WINDOWS.md) albo [przewodnika dla Linuksa](USER_GUIDE.md). Na Windows wybierz x64, chyba że potrzebujesz procesu x86 pod WOW64.
2. Do prób obok działającej aplikacji ustaw w osobnej sesji PowerShell `$env:WBEAM_PROFILE = 'winegui'`. Uruchom z niej panel i wybierz **Start host**. Zainstaluj tylko odpowiadający mu APK Preview po sprawdzeniu podpisu. Nie usuwaj istniejącej aplikacji przy niezgodnym podpisie.
3. Zacznij od wzorca 720p30, następnie wybierz **Mirror**. Windows używa ADB zarówno przez USB, jak i przez Wi-Fi. Dotyk wymaga osobnej zgody przy starcie połączenia przewodowego. Rozszerzenie pulpitu wymaga podpisanego sterownika IddCx.
4. Po awarii hosta uruchom go ponownie i rozpocznij transmisję z panelu. Nowy start na tym samym porcie tworzy nowy klucz. Po utracie samego połączenia aktywna sesja przyjmuje ponowne połączenie z dotychczasowym kluczem.

| Ustawienie Windows | Standard | Preview |
|---|---|---|
| Aplikacja Android | `com.wbeam` | `com.wbeam.winegui` |
| Sterowanie na komputerze | domyślnie 5001 | 25001 |
| Obraz na komputerze | port przydzielony urządzeniu | 25002–25999 |
| Porty Androida | port sesji, dodatkowo 5000, sterowanie 5001 | obraz 15000, sterowanie 15001 |
| Katalog użytkownika | `%LOCALAPPDATA%\WayBeam` | `%LOCALAPPDATA%\WayBeam\Preview` |

Nie dołączaj do raportów plików `wbeam-api-header`, `wbeam-session-*`, kluczy podpisujących ani zapisów komend zawierających dane uwierzytelniające.

## Wyniki lokalne dla `c62f15e1`

| Obszar | Wynik |
|---|---|
| Host Windows | Po 215 testów hosta i 4 testy protokołu na x64 i x86 (WOW64). |
| Panel egui | Po 21 testów dla każdej kombinacji architektury i profilu Standard lub Preview. Wliczono próbę z symulatorem ADB. |
| Android | Po 215 testów Standard i Preview, w tym tunel Java–Rust. Przeszło też 15 testów narzędzi pomiarowych i lint dla Standard. Dla obu APK sprawdzono identyfikator, wersję, manifest i podpis testowy. |
| Host Linux | 395 testów zaliczonych w WSL na ext4. Pominięto jeden test, który przejmuje schowek aktywnej sesji Wayland. Po zawieszeniu wykrywania GPU w WSL testy wykonano bez wtyczek NVCodec, VA i Vulkan. |
| Panel Tauri | 84 testy części natywnej i 160 testów interfejsu. Przeszła też kompilacja TypeScript i budowanie przez Vite. |
| Skrypty Linux | Przeszły kontrole skryptów, instalatora i zawartości pakietów DEB i RPM. |

Pakiety Windows mają wersję `0.2.0`, a host i APK identyfikator kompilacji `0.2.0.c62f1`. Sprawdzono zawartość ZIP i MSI (po 239 plików x64 i po 225 plików x86) oraz sumy SHA-256. Pakiety Windows są niepodpisane. APK podpisano lokalnym kluczem debug.

### Dwa odbiorniki z symulatorem ADB

Próbę wykonano na wersjach przenośnych. Pierwszy odbiornik pobierał wzorzec 720p30, drugi 1080p60. Podczas symulowanego odłączenia pierwszego zmierzono ciągłość odbioru na drugim. Na obu architekturach drugi odbiornik mógł ponownie nawiązać połączenie. Na x64 sprawdzono również wznowienie transmisji po restarcie hosta.

| Profil | Klatki podczas odłączenia | Luki w numeracji | Najdłuższa przerwa w odczycie | Średni odbiór 1080p w całej próbie |
|---|---:|---:|---:|---:|
| x64 Preview | 875 | 0 | 68 ms | 56,75 kl./s przez 18,48 s |
| x86 Standard | 895 | 0 | 67 ms | 55,72 kl./s przez 18,83 s |

Obie średnie były poniżej 58 kl./s. To krótkie pomiary na komputerze z generatorem obrazu i lokalnym dekoderem. Kryterium USB wymaga osobnego pomiaru prezentacji klatek na Androidzie przez 30 minut.

## Jak sprawdzić zmiany

- Na Linuksie uruchom [kontrole projektu](DEVELOPMENT.md#tests). W WSL użyj katalogu tymczasowego z obsługą uprawnień Unix. Testy celowo sprawdzają, czy prywatne pliki mają tryb `0600`.
- Na Windows wykonaj [budowanie dla obu architektur](WINDOWS.md#reproduce-the-build) i [testy z symulatorem ADB](WINDOWS.md#local-verification). Ustawienie `WBEAM_TUNNEL_HOST` na ścieżkę do programu `tunnel_host` włącza siedem dodatkowych testów Java–Rust. Sprawdź pliki ZIP i MSI według [instrukcji pakowania](../scripts/windows/PACKAGING.md).
- W próbie dwóch odbiorników zatrzymaj dopływ danych z pierwszego urządzenia i obserwuj drugie. Skontroluj kolejność pakietów, czas najdłuższej przerwy i ponowne połączenie. Pomiar odbioru na komputerze nie mierzy wyświetlania na ekranie tabletu.

## Odbiór sprzętowy

Wynik **27/32** pochodzi z [testów wersji 0.1.3](WINDOWS_DEVICE_PL.md). Przed wydaniem 0.2.0 trzeba powtórzyć na fizycznym tablecie odzyskiwanie obrazu przez Wi-Fi i potwierdzić pięć otwartych pozycji [listy odbioru](WINDOWS_PROGRESS.md).

| Pozycja | Próba i kryterium |
|---|---|
| 14. USB | Na Androidzie 14 lub nowszym przeprowadzić 30 minut transmisji 1080p60. Potwierdzić co najmniej 58 kl./s prezentacji, ciągłość raportów i widoczny ruch. Oddzielnie sprawdzić ponowne połączenie i 20 cykli startu i zatrzymania. |
| 22. Dotyk | Sprawdzić odmowę bez zgody, wielodotyk, obrót i trafienie w dziewięć punktów przy skalowaniu 100%, 125%, 150% oraz 200%. |
| 25. Sterownik | Uzyskać podpisany pakiet IddCx. Na maszynie testowej sprawdzić podpis, instalację i usunięcie sterownika z włączonymi zabezpieczeniami Windows. |
| 26. Rozszerzenie | Po spełnieniu punktu 25 sprawdzić niezależny ekran, zmianę rozdzielczości i przywrócenie układu monitorów po odłączeniu. |
| 27. Dwa urządzenia | Na dwóch fizycznych urządzeniach wybrać różne rozdzielczości. Po odłączeniu pierwszego drugi ekran ma nadal odbierać i wyświetlać obraz. |

Przed publikacją powtórz instalację, aktualizację i odinstalowanie MSI na czystym Windows. Procedura [wydania Linuksa i Androida](RELEASING.md) oraz ręczne budowanie Windows są oddzielne.
