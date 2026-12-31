# WayBeam Windows egui — wyniki odbioru z 30 grudnia 2026 r.

> Archiwum testów wersji 0.1.3. [Integracja 0.2.0](WINDOWS_INTEGRATION_PL.md) wymaga ponownego odbioru na urządzeniach.

**27 z 32 pozycji, czyli 84,375%. Rekomendacja pozostaje ograniczona do testów Preview.** Potwierdzono działanie bezprzewodowego ekranu i odzyskanie strumienia na tablecie. Do pełnego wydania brakuje pięciu kryteriów sprzętowych. Każde ma tę samą wagę. Procent nie określa nakładu pracy ani terminu wydania.

## Co się zmieniło od pierwszej analizy

| Obszar | Wynik | Znaczenie |
|---|---|---|
| #15 Wi‑Fi 720p30 | 1800,216 s, 1767 próbek, średnio 29,907 FPS po stronie Androida | Przez 30 minut bez rozłączenia, bez brakujących raportów i bez luk w numeracji próbek |
| Powrót obrazu | 6,707 s od przerwania TCP, w tym 4 s celowej niedostępności | Po przywróceniu łącza upłynęło ok. 2,7 s do potwierdzenia prezentacji. Bez kolejnego Start |
| Start i Stop | 20 kolejnych udanych cykli, każdorazowo zmiana obrazu na dwóch zrzutach i przywrócenie trzech wcześniejszych tras | Mediana czasu do pierwszej telemetrii 3,35 s, średnia 4,02 s, zakres 2,245–10,422 s |
| Wi‑Fi 1080p60 | 60,441 s, 61 próbek, średnio 59,347 FPS, bez rozłączenia | Dodatkowy pomiar pełnego HD na tym samym tablecie. Kryterium #14 dotyczy USB |
| Dwa symulowane odbiorniki | 720p30 i 1080p60, ciągłość numeracji drugiego podczas zaniku pierwszego | Test obejmuje jeden nieprzerwany odbiór i ponowne połączenie. Potrzebne są jeszcze dwa fizyczne urządzenia |

### Jak interpretować pomiary

Użyto tabletu Lenovo TB336FU z Androidem API 36 i osobnym pakietem `com.wbeam.winegui` w wersji `0.1.3.2d2d8`. Bezpośrednio przed instalacją wersja standardowej aplikacji `com.wbeam` wynosiła `0.1.3-alpha.7`. Wcześniejszy odczyt `alpha.5` pochodzi z innej chwili. Zachowano aplikację standardową i trasy 5000 → 5002, 5001 → 5001 i 5002 → 5002. Preview korzystał z 15000 → 25002 i 15001 → 25001. Po zatrzymaniu pozostawały tylko trzy pierwotne trasy.

Wzorzec był dynamiczny, kodowany w H.264. Sesje uruchamiano przez lokalne API serwera Windows x64 i aktywność Androida. Nie oceniano obsługi przycisków panelu przez użytkownika. Nie wysyłano obrazu prywatnego pulpitu ani danych dotykowych. Przy włączonym Preview pobrano zrzuty widocznego wzorca w rozdzielczości ekranu 2560×1600. Różnice pikseli potwierdzają zmianę obrazu między obserwacjami. Nie wykrywają każdego krótkiego zacięcia.

Wynik FPS jest średnią ważoną czasem między kolejnymi raportami Androida. W 720p30 mediana próbek wyniosła 29,97, piąty percentyl 28,52, a najniższa pojedyncza próbka 16,39 FPS. Maksymalna przerwa w obserwacji wyniosła 1,322 s. Licznik `dropped_frames` pozostał na 0, ale `too_late_frames` wzrósł z 2 do 125. Nie ma podstaw do twierdzenia, że każda klatka dotarła na czas. Brak wiarygodnej miary opóźnienia od źródła do wyświetlenia. Zerowe pola przy niedostępnej telemetrii nie oznaczają zerowego opóźnienia.

### Jak odtworzono awarie

1. **Utrata strumienia.** Lokalny przekaźnik pomiędzy przekierowaniem ADB i streamerem zamykał tylko połączenie wideo Preview. Przez 4 s odrzucał kolejne połączenia. Host zgłosił rozłączenie klienta. Po wznowieniu zmienił się identyfikator połączenia, a kolejne 27,457 s ruchu i dwa zrzuty potwierdziły powrót obrazu. Radio, ADB i API pozostały dostępne. Osobno pozostają przełączenie punktu dostępowego, uśpienie tabletu i utrata całego transportu ADB.
2. **Restart hosta.** W pierwszej próbie wystąpiło przekroczenie czasu oczekiwania na odczyt ADB. Po ponownym uruchomieniu host był w stanie IDLE. Nowy Start na komputerze przywrócił działanie na tym samym porcie i dekoder wznowił pracę. Sam rozruch demona nie przywraca automatycznie udostępniania.
3. **Zanik jednego odbiornika.** Symulator ADB zgłasza utratę urządzenia A. Odbiornik B musi w czasie tej przerwy dostawać dane na tym samym połączeniu, zachować numerację klatek, nie przekroczyć 3 s przerwy w odczycie i odebrać co najmniej 60 dalszych klatek po usunięciu A. Osobna próba sprawdza jego ponowne połączenie.

## Pięć otwartych pozycji i zależności

| Priorytet | Dostęp i przebieg | Warunek odbioru |
|---|---|---|
| #14, USB | Podłączyć TB336FU przewodem danych, zaakceptować debugowanie USB, wybrać seryjny identyfikator USB. Uruchomić dynamiczny wzorzec 1920×1080 przy 60 FPS i ponowić próbę po odpięciu | Średnio co najmniej 58 FPS prezentacji Androida, obraz potwierdzony wizualnie, 30 minut spójnej telemetrii i odtworzenie działania po powrocie urządzenia |
| #22, dotyk | Po uzyskaniu USB włączyć zgodę na dotyk dla jednej sesji i użyć wydzielonej planszy. Sprawdzić 100%, 125%, 150% i 200% przy obrotach 0°, 90°, 180° i 270° | Dziewięć pól w każdej konfiguracji, co najmniej dwa kontakty, poprawny monitor, brak aktywnych kontaktów po utracie fokusu, obrocie, Stop, wyjściu i odłączeniu |
| #25, sterownik | Równolegle przejść proces podpisania przygotowanego pakietu IddCx. Potrzebny jest dostęp do kanału podpisywania oraz wydzielony komputer x64 | Zgodny podpisany katalog, weryfikacja pakietu, instalacja i uruchomienie na docelowym systemie z włączonymi zabezpieczeniami. Niepodpisany CAB służy wyłącznie do dalszego przygotowania |
| #26, Extend | Po #25 zanotować topologię i ustawienia fizycznych ekranów, utworzyć osobny ekran, przechwycić go przez WGC, zmienić rozdzielczość i obrót | Widoczny niezależny obraz, prawidłowy monitor po zmianach, usunięcie tylko monitora danej sesji po Stop, odłączeniu i zakończeniu procesu |
| #27, dwa urządzenia | Dwa rzeczywiste Androidy, różne profile i porty, równoległy zapis obrazu oraz telemetrii. Odłączyć i podłączyć kolejno oba, sprawdzić dotyk na właściwym ekranie | Brak przerwy i zmiany sesji drugiego klienta, brak pomieszania metryk, uprawnień, wejścia i tras. Dwie nazwy jednego tabletu nie wystarczają |

Kolejność minimalizuje zależności. Podłączenie jednego kabla otwiera próbę #14 i przygotowanie #22. Drugie urządzenie umożliwia rozpoczęcie #27 niezależnie od podpisania sterownika. Próba #26 zależy bezpośrednio od #25. Szczegóły procedur zawierają [instrukcja Windows](WINDOWS.md) i [wcześniejsza analiza ryzyk](WINDOWS_REMAINING_PL.md).

## Co poprawiono i co nadal obarczone jest ryzykiem

- **ADB i sesje.** Preview rozróżnia USB od Wi‑Fi. Zmiana numerowanego aliasu mDNS jest dopuszczalna tylko przy jednoznacznym dopasowaniu. Zablokowano przejęcie obcych tras i użycie sesji z innego transportu przez spóźnione żądanie. Po błędzie Start można zwolnić nieaktywną sesję. Odrzucony Start nie kasuje zaplanowanego ponownego łączenia bez PID. Do rozstrzygnięcia pozostają opóźnione żądania ze starego uruchomienia przy ponownym użyciu dokładnie tej samej pary urządzenia i portu.
- **Próba restartu.** Dwa razy próba odczytu listy tras ADB przed ponownym włączeniem serwera przekroczyła 15 s. Widziano połączenie ADB w stanie `SYN_SENT` do brakującego portu 25001. Po odwróceniu kolejności najpierw uruchomiono API. Kontrolowany restart przywrócił jego dostępność po 2,261 s. Po pięciu sekundach nadal było IDLE. Start na PC przywrócił obraz bez uruchamiania aplikacji Androida po raz drugi. To wynik jednej próby tej kolejności, a nie gwarancja maksymalnego czasu ponownego połączenia.
- **Telemetria.** Obserwator wymaga ruchu przed faktycznie zgłoszonym rozłączeniem i co najmniej 10 s stabilnego ruchu po ostatnim powrocie. Rozróżnia zanik raportów i brak klienta. Weryfikuje tożsamość sesji, zegar Androida, świeżość i czas działania hosta. Przeszło 15 testów, w tym fałszywie dodatnie sytuacje z pierwszej analizy.
- **H.264.** Poszerzono diagnostykę wyboru kodera i oczekiwania na dostęp do transmisji. Wcześniejsza awaria pojedynczego startu po 45 s nie ma udowodnionej przyczyny. Dwadzieścia kolejnych sukcesów zawęża ryzyko, ale go nie wyklucza. Zachować kompletny log przy następnym niepowodzeniu.
- **Dystrybucja.** Przy opcjonalnym dołączaniu standardowego APK skrypt sprawdza pakiet, wersję, kod, odcisk certyfikatu i zgodność skopiowanego pliku. APK Preview jest osobny. Windows ZIP i MSI to niepodpisane wersje do testów. APK ma lokalny podpis debug. Nie opublikowano artefaktów.

### Powtarzalność pamięci i grafiki

W 15 niezależnych uruchomieniach panelu sprzed zmiany renderera wykonano po pięć powtórzeń w trzech konfiguracjach. Każde trwało co najmniej 64 s, po czym wysłano żądanie zamknięcia tylko do badanego okna. Wszystkie zakończyły się normalnie. Mediany pięciu końcowych odczytów w każdym powtórzeniu dały następujące wyniki.

| Konfiguracja | Mediana powtórzeń | Zakres |
|---|---:|---:|
| x64 bez hosta | 63,82 MiB | 63,50–72,84 MiB |
| x64 z lokalnym hostem i atrapą ADB | 64,25 MiB | 64,06–64,37 MiB |
| x86 z lokalnym hostem i atrapą ADB | 60,20 MiB | 59,63–60,86 MiB |

W osobnym porównaniu bez hosta końcowy plik x64 egui dał **64,54 MiB**, a Tauri razem z sześcioma procesami WebView2 **312,88 MiB**. Oba panele uruchomiono z ukrytym oknem, na osobnych profilach, z atrapą ADB i próbkowaniem co 2 s. Tauri to lokalna kopia interfejsu z wyłączonymi integracjami uniksowymi. Suma zestawów roboczych może wielokrotnie uwzględnić strony współdzielone. Mierzono panel, bez doliczania serwera i kodera. Wcześniejsze 119,7 MiB dla egui nadal uzasadnia powtórzenie testu po długim użyciu i na innych sterownikach graficznych.

Na czystej instalacji Windows bez dodatkowego runtime'u brakowało bibliotek Visual C++. Poprawione pakiety zawierają wymagane biblioteki uruchomieniowe dla konkretnej architektury. W gościu bez wirtualnego GPU systemowy OpenGL nie wystarczał do utworzenia okna. Dodano jednokrotne przejście na Direct3D 12 tylko przed utworzeniem panelu. Osobny błąd x86 `0x80070057` odtworzono przed poprawką i usunięto przez dopasowanie wyrównania danych do rozmiaru wskaźnika. Opis zawiera [instrukcja budowania](../scripts/windows/PACKAGING.md#direct3d-fallback-on-x86). Nie udało się potwierdzić, czy te dwa problemy odpowiadały również za dawny incydent zamknięcia okna.

### Których plików dotyczą wyniki

Pierwszy zweryfikowany zestaw x64 posłużył do pomiaru półgodzinnego, dwudziestu cykli oraz pierwszej próby powrotu obrazu. Minutową próbę pełnego HD wykonano na kolejnym kandydacie. Na końcowym x64 powtórzono wymuszony restart hosta i przerwanie strumienia. Po odcięciu TCP na 4 s obraz wrócił po **6,916 s** od początku przerwy, a telemetria potwierdziła następne 27,421 s ruchu. Powtórzenie dwóch symulowanych odbiorników dało 985 klatek B podczas odłączenia A, maksymalnie 38 ms pomiędzy odczytami i zero luk w numeracji.

Testy panelu z włączonym testem korzystającym z atrapy ADB dały po 18 sukcesów dla każdej kombinacji architektury i profilu. Wcześniejsze testy Androida dały po 116 sukcesów na wariant. Przebiegi x86 dotyczą procesów WOW64 na Windows x64. Wsparcie natywnego 32-bitowego Windows i działanie na wszystkich sterownikach graficznych pozostają niepotwierdzone.

## Końcowy zestaw do prób

| Kontrola | x64 | x86 pod WOW64 |
|---|---:|---:|
| Testy hosta i streamera | 183 zaliczone | 183 zaliczone |
| Testy rdzenia protokołu | 4 zaliczone | 4 zaliczone |
| Liczba zgodnych plików w ZIP i MSI | 211 | 199 |
| Panel w spoczynku z hostem, ostatnia próba z katalogu gotowego do użycia | 64,78 MiB | 60,84 MiB |
| Wykrycie kodera na komputerze / w czystym systemie | nvenc264 / mf264 | nvenc264 / mf264 |
| Instalacja, aktualizacja, skrót, uruchomienie panelu i usunięcie | zaliczone | zaliczone |

W Windows Sandbox 10.0.19041 wyłączono wirtualny GPU i sieć. Nie doinstalowywano bibliotek VC++ globalnie. Najpierw przetestowano x64, po sprawdzeniu usunięcia produktu uruchomiono x86 w tym samym gościu. Obie wersje użyły Direct3D 12 i zamknęły się normalnie. Próba wykrywania H.264 korzystała z pustego rejestru wtyczek. Nie przesyłano obrazu z gościa. Bazowa wersja MSI 0.1.2 była przygotowana z wcześniejszych plików na potrzeby sprawdzenia aktualizacji do 0.1.3. Nadal warto powtórzyć migrację z rzeczywistym poprzednim wydaniem i zachowanym profilem użytkownika.

W zestawie lokalnym są pliki `README-PL.txt`, `SHA256SUMS.txt`, `BUILD.json` i `SOURCES.sha256`. Dwa ostatnie wiążą sumy programów z bazą Git i lokalnymi zmianami źródeł. Numer wersji sam nie identyfikuje wszystkich poprawek. W katalogu `reports` znajdują się podsumowania pomiarów, testów i instalacji. Pełne surowe logi i obrazy prób pozostają poza paczkami.

Na koniec zatrzymano strumień i procesy testowe, przywrócono na pierwszy plan istniejące zadanie standardowej aplikacji i ponownie porównano trzy trasy ADB z zapisem początkowym. Pozostawiono zainstalowaną osobną aplikację Preview. Nie zainstalowano sterownika.
