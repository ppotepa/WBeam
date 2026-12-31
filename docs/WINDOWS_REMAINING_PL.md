# WayBeam Windows egui — co zostało do odbioru

> Archiwum testów wersji 0.1.3. [Integracja 0.2.0](WINDOWS_INTEGRATION_PL.md) wymaga ponownego odbioru na urządzeniach.

**Aktualizacja po próbach fizycznych · 27/32 pozycji, czyli 84,375%.** Wyniki i pięć otwartych pozycji opisuje [raport z testów](WINDOWS_DEVICE_PL.md). Przeszedł test powrotu strumienia TCP przez Wi‑Fi. Utrata całego połączenia ADB i wyłączenie radia wymagają osobnej próby.

## Stan wyjściowy przed testami z 30 grudnia 2026 r.

Poniższa analiza dokumentuje wcześniejszy stan 26/32. Zawarte w niej liczby, odwołania do wierszy i informacje o dostępności urządzeń dotyczą chwili sporządzenia analizy.

Wersja nadaje się do kontrolowanych prób Preview. Najbliższym celem jest **widoczny, ruchomy obraz 720p30 na TB336FU i samoczynny powrót obrazu po krótkim zaniku Wi‑Fi**. Do tego testu wystarczy osobna aplikacja Preview i generator obrazu. Sterownik i dostęp do zawartości pulpitu mogą poczekać.

Licznik pochodzi z [listy kontrolnej](WINDOWS_PROGRESS.md). Każda pozycja ma taką samą wagę. Spośród sześciu otwartych pozycji cztery dotyczą bezpośrednio Androida, a dwie wymagają podpisanego sterownika. Część prac przekrojowych, w tym usterki wykryte po wcześniejszych testach, nie ma osobnych pól. **81% nie pozwala obliczyć czasu do wydania.**

Analiza dotyczy `E:\Git\WBeam-win-egui`, gałęzi `work/win-egui`, bazy `2d2d86bb2c8f` z lokalnymi zmianami. Przed dodaniem raportu zidentyfikowałem 49 zmodyfikowanych plików i 52 nieśledzone pliki. Odwołania do wierszy odnoszą się do tego stanu. Sprawdziłem kod, skrypty odbioru, poprzednie logi i bieżące pliki dystrybucyjne. Nowe próby objęły wyłącznie symulowane dane oraz serwer x64 z lokalną transmisją wzorca i atrapą ADB. Nie instalowałem aplikacji ani sterownika, nie zmieniałem tras tabletu, nie uruchamiałem przechwytywania pulpitu ani dotyku.

### Najważniejsze ustalenia w skrócie

- **Pomiar Wi‑Fi wymaga poprawki przed odbiorem.** Skrypt potrafi zaliczyć 90-sekundowy test z ostatnimi 88 sekundami bez połączenia. W osobnym przypadku za przerwę uznał sam brak próbki.
- **Start obrazu bywa zawodny.** W nowej próbie x64 serwer przerwał uruchamianie pojedynczego strumienia po 45 s. Kolejna próba bez restartu powiodła się. Przyczyna pozostaje otwarta.
- **Restart procesu wymaga jawnego wznowienia w badanej ścieżce.** Dotychczas robił to skrypt. Automatyczny powrót obrazu po krótkim zaniku sieci na Androidzie czeka na sprawdzenie.
- **Jednoczesny odbiór działał lokalnie.** Po wysłaniu Stop A odbiornik B przyjął jeszcze 515 jednostek bez utraty ciągłości numeracji.
- **Do wydania trzeba powiązać logi z właściwymi plikami panelu.** Wszystkie pięć sum pakietów jest poprawnych. Archiwalne katalogi zawierają wcześniejszy panel dla obu architektur.

Sekcje 2–3 opisują wyniki prób i ryzyka w kodzie. Sekcje 4–6 zawierają procedury odbioru. W sekcji 7 jest proponowana kolejność prac, a w sekcji 8 ścieżki do dowodów.

## 1. Sześć otwartych pozycji

| Etap i numer | Co już działa w próbach | Warunek zamknięcia | Licznik po kolejnym etapie |
|---|---|---|---|
| B · #15 Wi‑Fi | Generator, tunele w symulacji, ponowne otwarcie TCP | Ruch na TB336FU, krótka rzeczywista przerwa, automatyczny powrót bez kliknięcia, brak zmian obcych tras. Osobny wynik po restarcie hosta | 27/32 ≈ 84% |
| C · #14 USB | Lokalny strumień H.264, licznik prezentacji Androida | Fizyczne USB, obraz 1920×1080 przy 60 Hz źródła, średnia klienta ≥58 FPS, 30 min telemetrii, widoczny ruch, rozłączenie i powrót. Pokryć też 20 kolejnych cykli | 28/32 ≈ 88% |
| D · #22 dotyk | Obsługa gestów i ich anulowania, testy mapowania, plansza | Rzeczywiste trafienia, cztery skale DPI, obrót także o 180°, multitouch, utrata fokusu i brak pozostawionych kontaktów | 29/32 ≈ 91% |
| E · #25 IddCx | Weryfikacja INF, zgodne symbole i niepodpisany CAB x64 | Zweryfikowany zwrotny pakiet Microsoftu, urządzenie testowe, poprawne załadowanie i komunikacja bez osłabienia ochrony | 30/32 ≈ 94% |
| F · #26 Extend | Obsługa monitora i WGC w kodzie, odmowa przy braku sterownika | Niezależny ekran, zmiana rozmiaru, poprawny obraz, automatyczne usunięcie i zachowanie wszystkich pozostałych ekranów | 31/32 ≈ 97% |
| G · #27 dwa urządzenia | Dwa syntetyczne strumienie, krótka ciągłość drugiego po zatrzymaniu pierwszego | Dwa fizyczne urządzenia, rozdzielone metryki i wejście, odłączenie każdej strony w obu kierunkach, powrót bez zakłócenia drugiej | 32/32 = 100% |

Podane procenty zakładają kolejność z planu. Etap A nie dodaje punktu. Nadal wymaga domknięcia diagnostyki panelu. Osobno pozostają powtarzalność uruchomienia, cel RAM oraz spójność wydania.

## 2. Najważniejsze wyniki nowych prób

### 2.1. Test Wi‑Fi przepuszcza awarię końcową

Wykonałem funkcję `main()` z [check-android.py](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/scripts/windows/check-android.py) z kontrolowanym zegarem, odpowiedziami API i fikcyjnym API Androida 36. Użyłem oryginalnego kodu podejmującego decyzję o zaliczeniu. Poniższe 90 i 1800 sekund to **czas symulowany**.

| Dane wejściowe | Decyzja skryptu | Ocena |
|---|---|---|
| 90 s, 30 FPS, żadnej przerwy, wymagane odzyskanie | FAIL | Poprawna odmowa |
| Połączenie trwa, znika tylko jedna próbka | PASS, `recovered=true` | Błąd. Brak dowodu zerwania |
| 0 FPS na początku, przerwa, jeden raport 30 FPS w 2. sekundzie, potem urządzenie offline do końca | PASS, 2 próbki, końcowa luka 88 s | Błąd. Brak potwierdzenia obrazu przed i na końcu próby |
| Dobry początek, rozłączenie, jedna dobra próbka, ponowne rozłączenie na ostatnie 88 s | PASS | Błąd. Wynik pamięta wcześniejszy sukces |
| 5 s przerwy w środku, następnie ciągły ruch | PASS | Poprawny przypadek kontrolny |
| Zwykła próba 720p30, wszystkie 91 próbek po 0 FPS | PASS | Sprawdza ciągłość raportów. Do potwierdzenia obrazu potrzebne dodatkowe kryterium |
| USB przy 57 i 58 FPS przez 1800 s | Odpowiednio FAIL i PASS | Granica średniej działa na poprawnych danych |
| USB, 59 FPS, tylko 5 s | PASS | Dopuszczalny szybki test. Nie wystarcza do odbioru stabilności |

**Przyczyna.** Wiersze 34–37 łączą brak próbki i odłączonego klienta. Wiersze 66–67 zapamiętują dowolny późniejszy dodatni FPS. Wiersze 124–130 w trybie odzyskiwania pomijają kontrolę końcowej luki. Skrypt nie obserwuje samej awarii sieci ani działań operatora. Błąd odczytu API podczas restartu hosta przerywa pomiar.

**Najpierw poprawić test.** Rejestrować odrębne stany „obraz działa”, „przerwa potwierdzona”, „pierwsza nowa klatka”, „stabilny powrót”. Brak telemetrii oznaczać jako brak danych. Po drugim zaniku wymagać kolejnego powrotu. Zapisywać czas przerwy z niezależnego źródła, zdarzenia Start/Stop, połączenie klienta, zmiany sesji i obserwację człowieka. Krótki zanik może nie zerwać TCP, dlatego sam stan gniazda też nie rozstrzyga wyniku.

Proponuję zacząć od 5 s stabilnego ruchu przed przerwą, 10 s po powrocie i ostatniej ważnej próbki nie starszej niż 3 s. To proponowane parametry testu. Plan wymaga automatycznego powrotu obrazu i nie określa takich czasów. Utrwalić wszystkie powyższe przypadki w [test_android_metrics.py](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/scripts/windows/test_android_metrics.py). Sprawdzać zarówno pole `recovered`, jak i wynik całego polecenia.

### 2.2. Po restarcie serwera wymagany jest nowy Start

Wymusiłem zakończenie testowego serwera x64 i uruchomiłem go ponownie z tym samym katalogiem stanu. Po uzyskaniu gotowości API odłożyłem wysłanie wznowienia. Sześć odczytów od 0 do 5 s pokazało `IDLE`, `run_id=0`, port bazowy 25000 i brak procesu transmisji. Po żądaniu `POST /v1/start` z testu odzyskano port 25002 i dekodowalny wzorzec. Dalsza część tej samej próby zakończyła się błędem opisanym niżej.

- [check-host.py, w. 228–245](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/scripts/windows/check-host.py) wysyła żądanie sam. Komentarz przypisujący tę czynność Androidowi jest mylący.
- [Rejestr sesji, w. 145–155 i 219–235](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/host/rust/crates/wbeamd-server/src/server/session_registry.rs) ignoruje stary numer portu podpowiedziany przez Preview. Przy nowym starcie może odzyskać własną rezerwację.
- [StreamSessionController, w. 11–12 i 53–70](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/android/app/src/main/java/com/wbeam/stream/StreamSessionController.java) pozostawia inicjowanie sesji komputerowi. [StatusPoller, w. 280–284](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/android/app/src/main/java/com/wbeam/api/StatusPoller.java) uruchamia dekoder przy `STREAMING`. [StreamReconnectLoop, w. 128–147](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/android/app/src/main/java/com/wbeam/stream/StreamReconnectLoop.java) ponawia połączenie z rosnącą przerwą do 5 s.

**Konsekwencja dla odbioru.** Plan wymaga automatycznego powrotu po krótkim zerwaniu Wi‑Fi. Restart serwera należy przetestować osobno. Proponuję po pełnym restarcie pokazać w panelu jednoznaczny stan „uruchom ponownie” i wymagać świadomego Start. Sprawdzić również wariant z pozostawioną aplikacją na Androidzie. Ewentualne automatyczne odtwarzanie transmisji po awarii wymaga oddzielnej decyzji, zwłaszcza dla obrazu pulpitu i uprawnień do dotyku.

### 2.3. Potwierdzony błąd startu na serwerze z paczki x64

W `audit\isolation.log` po poprawnym cyklu i odzyskaniu portu następny samodzielny start wzorca 1280×720 przy 30 FPS zakończył się `ERROR`. Pierwszy enkoder `nvenc264` zgłosił brak zakodowanej próbki w 3 s. Po 45 s mechanizm nadzorujący przerwał uruchamianie. Druga sesja nie zdążyła wystartować. To rzeczywista nieudana próba na lokalnym obrazie syntetycznym. Nie ma podstaw do przypisywania winy Androidowi, drugiemu urządzeniu ani konkretnemu sterownikowi GPU.

- W [pipeline/windows.rs, w. 31–125](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/host/rust/crates/wbeamd-streamer/src/pipeline/windows.rs) po niepowodzeniu następuje przejście potoku do `Null`, potem próba kolejnego dostępnego kodera. Czas operacji zmiany stanu i tworzenia potoku nie jest oddzielnie ograniczony tym samym zegarem. Z końcówki logu nie wynika, w której operacji upłynęło pozostałe kilkadziesiąt sekund.
- [host.rs, w. 208–282](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/desktop/apps/desktop-egui/src/host.rs) czeka do 12 s na przypisanie sesji i osobno do 16 s na żywy proces. [panel.rs, w. 391–432](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/desktop/apps/desktop-egui/src/panel.rs) uruchamia wtedy aplikację. Żywy proces, pierwsza klatka hosta, połączenie TCP, pierwsze wydarzenie prezentacji i obraz widoczny użytkownikowi to różne momenty.
- Wcześniejsza udana seria 20 startów dała średnio 3,97 s, medianę 2,785 s, p95 9,01 s metodą najbliższej rangi i maksimum 12,29 s do stanu sprawdzanego przez skrypt. W starszej próbie skrypt sam przekroczył swój dawny limit 25 s w cyklu 14. Nowa awaria doszła do limitu samego hosta mimo zwiększenia czasu skryptu do 50 s.

**Następny eksperyment.** Zachować pełne logi od utworzenia procesu. Dodać czasy rozpoczęcia i końca wyboru kodera, budowania potoku, `Playing`, oczekiwania na pierwszą próbkę, `Null`, zwalniania zasobów i wejścia w następny koder. Rejestrować dostępne kodery, GPU, użycie pamięci wideo i obciążenie w tej samej osi czasu. Odtworzyć osobno zimny start, szybki Stop/Start, restart procesu oraz start drugiej sesji. Wymusić kontrolowany brak próbki w teście zastępczym. Sprawdzić, czy następny koder rzeczywiście rusza i czy po niepowodzeniu zwolniono proces, port i trasy. Nie wydłużać kolejnego limitu bez ustalenia miejsca przestoju. Zachować każdą nieudaną próbę w statystykach również po udanym powtórzeniu.

### 2.4. Dwa lokalne odbiorniki pracowały jednocześnie

Standardowy [test dwóch urządzeń, w. 246–278](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/scripts/windows/check-host.py) uruchamia dwa nadajniki. Odbiera dane po kolei, następnie otwiera drugie połączenie ponownie po zatrzymaniu pierwszej sesji. Flaga symulowanej niedostępności działa na odczyt mapowań atrapy. Nie odtwarza fizycznego zniknięcia pojedynczego Androida.

W drugiej, rozszerzonej próbie bez restartu dodałem dwóch równoczesnych odbiorców do testu. A odbierał 720p30 przez 25002, B odbierał 1080p60 przez 25003. Przy obu aktywnych połączeniach skrypt wysłał Stop A. Połączenie A zostało zamknięte. B odebrał **632 jednostki WBTP w 10 s na jednym gnieździe, z czego 515 po rozpoczęciu wywołania Stop A**. Nie było luk w numeracji. Największy odstęp między odczytami nagłówków wyniósł 79,1 ms. Test sprawdził dekodowalność początku strumienia. Po zakończeniu odbioru udało się też otworzyć nowe połączenie B.

Ten wynik potwierdza krótką ciągłość transportu po kontrolowanym Stop. Odczyt buforowanych danych może chwilowo przekraczać częstotliwość źródła. Nie wyprowadzać z 632 jednostek wniosku o 63,2 FPS na ekranie. Do #27 brakuje realnej utraty ADB jednej strony oraz obserwacji obrazu, wejścia i metryk obu urządzeń.

## 3. Wi‑Fi, ADB i tożsamość sesji

### Stan tabletu i ochrona obecnej instalacji

Odczyt ADB potwierdził jeden TB336FU, API 36, łączność bezprzewodową, nazwę mDNS z sufiksem `(2)` i pakiet `com.wbeam`. We wcześniejszym odczycie aplikacja miała wersję `0.1.3-alpha.5`. Preview nie było na liście pakietów. Na tablecie są trzy chronione trasy, w kierunku urządzenie → komputer, **5000 → 5002, 5002 → 5002, 5001 → 5001**. Brak podłączonego klienta USB i drugiego urządzenia.

[Konfiguracja profili](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/host/rust/crates/wbeamd-core/src/infra/windows_profile.rs) rozdziela aplikacje. Preview wymaga `WBEAM_PROFILE=winegui` w procesie panelu i serwera, APK `com.wbeam.winegui`, portów 15000 i 15001 na Androidzie, API 25001 i strumieni 25002–25999. Sama instalacja MSI nie wybiera profilu Preview. [Weryfikator i instalator](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/scripts/windows/install-preview.ps1) obsługuje sprawdzenie pliku bez instalowania. Przed instalacją porównać identyfikator, wersję, kod i certyfikat ze znanym źródłem. Panel przy starcie sprawdza m.in. obecność pakietu, więc sprawdzenie pliku przed instalacją pozostaje ważne.

### Dlaczego potrzebujemy kilku odrębnych prób

| Sytuacja | Zachowanie wynikające z kodu | Co trzeba zapisać albo poprawić |
|---|---|---|
| Krótka przerwa, ten sam serwer i alias | Android ponawia połączenie. Host może ponowić tunele | Przed zerwaniem i po nim pokazać ruch wzorca, zmierzyć czas do pierwszej nowej klatki i potwierdzić brak ręcznego Start |
| Znika ADB | Przy braku klienta host sprawdza urządzenie co około 3 s, po ≥15 s od pierwszego stwierdzonego braku może zamknąć sesję | Wykonać przerwę 3–5 s, próbę graniczną i osobno około 25 s. Dla długiej przerwy sprawdzić porządkowanie i ponowny Start. 15 s nie jest gwarantowanym czasem liczonym od wyłączenia Wi‑Fi |
| ADB nie odpowiada | Brak odpowiedzi sam nie oznacza zniknięcia. Nie zeruje też wcześniej rozpoczętego licznika braku urządzenia | Sprawdzić ciągi „brak → timeout → obecny” i „brak → timeout → brak”. Sprawdzić, czy monitor nie pozostaje po trwałej awarii ADB |
| Stan `RECONNECTING` | Szybkie odnowienie w `check_device` jest ograniczone do `STREAMING`. Istnieje niezależny mechanizm odświeżania co 120 s dla startu i ponawiania | W logu oznaczyć faktyczne przejścia i powody odtworzenia trasy. Nie zakładać, że każdy powrót potrwa 120 s |
| Zmienia się alias mDNS | Aktywna sesja rozpoznaje urządzenie po wspólnej części nazwy. Wczytanie rezerwacji z dysku wymaga dokładnego poprzedniego identyfikatora. Sprawdzanie trasy też obejmuje alias | W atrapie wymusić `nazwa → nazwa (2)` podczas transmisji oraz po restarcie, z zachowanymi i utraconymi trasami. Rozróżnić odmowę z powodu niepewnej własności od awarii obrazu |
| USB i Wi‑Fi tego samego tabletu | Windows nie przenosi sesji USB na Wi‑Fi. W stronę Wi‑Fi → USB dopuszcza dopasowanie urządzenia | Na czas pomiarów użyć jednego transportu na tablet. Potwierdzić wybraną trasę w ADB, szczególnie po powrocie. Dwa identyfikatory jednego tabletu nie spełniają #27 |
| Kolizja portów | `--no-rebind` chroni istniejące mapowania. Rejestr sprawdza własne porty i pliki rezerwacji, bez uprzedniego sprawdzenia zajętości przez obcy proces Windows | Zająć 25002 w wydzielonej próbie. Wymagać innego wolnego portu lub czytelnej odmowy, bez uruchomienia klienta na obcej usłudze i bez zmian obcych tras |

Podstawą są [logika obecności, w. 566–578, 822–828 i 3223–3293](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/host/rust/crates/wbeamd-core/src/lib.rs), [rozpoznawanie transportu, w. 296–338](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/host/rust/crates/wbeamd-core/src/infra/adb.rs), [normalizacja nazwy](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/host/rust/crates/wbeamd-core/src/domain/device_name.rs) oraz [rezerwacje i mapowania, w. 56–104, 183–262, 297–363](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/host/rust/crates/wbeamd-core/src/infra/adb/windows.rs).

**Ryzyko przy sprzątaniu.** Serwer sprawdza trasę przed usunięciem i po nim. Między odczytem a operacją `--remove` inny proces może zmienić wpis. W razie niepewności pozostaje rezerwacja `.lease`. Przetestować zmianę celu podczas Stop, przerwanie ADB po pierwszym z dwóch mapowań i wielokrotne znikanie aliasu. W diagnostyce pokazać powód blokady portu i procedurę ponownej weryfikacji. Unikać zbiorczego usuwania tras lub rezerwacji na podstawie samego wieku. To ryzyka z analizy kodu. Nie zaobserwowałem usunięcia cudzej trasy.

### Czy spóźniona wiadomość może trafić do kolejnej sesji?

[SessionIdentity.sameSession](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/android/app/src/main/java/com/wbeam/api/SessionIdentity.java) porównuje nazwę i port. [ClientMetricsReporter](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/android/app/src/main/java/com/wbeam/telemetry/ClientMetricsReporter.java) zapamiętuje adresata przed wysyłką, a [HostApiClient](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/android/app/src/main/java/com/wbeam/api/HostApiClient.java) sprawdza go ponownie. [Rejestr serwera, w. 466–493](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/host/rust/crates/wbeamd-server/src/server/session_registry.rs) preferuje znane urządzenie przed podpowiedzią portu. [Odbiór metryk, w. 1804–1847](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/host/rust/crates/wbeamd-core/src/lib.rs) odrzuca stare dane poza `STREAMING`. Nie widać tu sprawdzenia, czy próbka pochodzi z bieżącego uruchomienia po ponownym użyciu tej samej pary urządzenie–port.

**Hipotezy do rozstrzygnięcia testami, bez potwierdzonego incydentu na urządzeniu**

1. Zatrzymać dostarczenie ostatniej próbki w teście, wykonać Stop/Start na tym samym porcie i dostarczyć starą próbkę. Nie powinna zastąpić nowych metryk ani wpłynąć na dobór jakości czy restart.
2. Opóźnić wykonanie Stop po stronie Androida, w tym ponowienie HTTP i aktualizację interfejsu. Wprowadzić nowe uruchomienie przez `onNewIntent`. Stare polecenie ani jego wynik nie mogą wyłączyć nowego strumienia.
3. Po dwukrotnym użyciu tego samego portu sprawdzić zmianę uprawnienia dotykowego oraz pierwszy gest. Poprzedni gest i poprzednie zezwolenie mają wygasnąć.
4. Jeśli testy potwierdzą problem, powiązać żądania zmieniające stan i metryki z identyfikatorem konkretnego uruchomienia, rozróżniającym też restart serwera. Numer `trace_id` klienta opisuje lokalne połączenie i numer próbki. Nie daje samodzielnie takiej gwarancji.

## 4. Odbiór obrazu i wydajności

### Wi‑Fi i USB krok po kroku

1. **Przed każdą serią** zapisać sumy plików, wersję systemu, architekturę, GPU, sterownik, stan zasilania, transport, wersję aplikacji, numer API i aktualne trasy. Zanonimizować identyfikator tabletu w raporcie. Przerwać w razie kolizji z chronioną trasą lub niezgodności aplikacji.
2. **Po uzyskaniu zgody na Preview** użyć [procedury instalacji](WINDOWS.md) dla konkretnego TB336FU. Uruchomić panel i host w profilu Preview. Wybrać **Stream test pattern**, 1280×720, 30 FPS. Potwierdzić ruch wzorca, prawidłowe proporcje, brak zatrzymania na pierwszej klatce i zgodność odczytów klienta. Nie potrzeba trybu Mirror ani dotyku.
3. **Próba Wi‑Fi** obejmuje stabilny początek, kontrolowany krótki zanik na izolowanym łączu i obserwację powrotu bez naciskania Start. Zanotować moment odzyskania sieci, ADB, pierwszych danych i pierwszego widocznego ruchu. Powtórzyć po zmianie aliasu. Długi zanik i restart serwera zapisać jako odrębne wyniki.
4. **Próba USB** wymaga przewodu danych oraz fizycznie potwierdzonego transportu przewodowego. Po krótkiej próbie kontrolnej ustawić dynamiczny wzorzec 1920×1080 przy 60 FPS. Obserwować ≥1800 s bez planowanego przerywania. Zapisać średnią Androida, najgorsze okna, najdłuższą lukę, utracone klatki, opóźnienia dekodowania, przerwy w raportach i ewentualne zmiany ustawień. Osobno sprawdzić odłączenie i ponowne podłączenie.
5. **20 kolejnych cykli** od Start w panelu przez świeżą klatkę i widoczny ruch do Stop, końca procesu oraz zwolnienia portów i własnych tras. Przy błędzie zachować numer cyklu i dowody. Po poprawce rozpocząć nową serię. Odbiór na prawdziwym urządzeniu zamyka lukę między sprawdzoną pętlą TCP i działaniem aplikacji. Plan nie wymaga osobnych 20 cykli dla każdej kombinacji sprzętu.
6. **Po serii** sprawdzić obecność standardowej aplikacji i zachowanie wszystkich trzech wcześniejszych przekierowań. Dane testowe ograniczyć do telemetrii i odnotowanej obserwacji wzorca, bez treści prywatnego pulpitu.

Przykładowe polecenia obserwacyjne z katalogu repozytorium dla już uruchomionego wzorca, po wybraniu odpowiedniego transportu. Obecny test Wi‑Fi wymaga ręcznej weryfikacji opisanej w sekcji 2.1.

```powershell
python -B scripts/windows/check-android.py --serial "$wifiSerial" --seconds 90 --require-recovery
python -B scripts/windows/check-android.py --serial "$usbSerial" --seconds 1800 --usb-1080p60
```

### Jak interpretować FPS

| Warstwa | Co wiemy | Co z tego wynika |
|---|---|---|
| Pakiet x64, NVENC, lokalne TCP | 5406 jednostek H.264 w 90 s, 60,07/s, 8,94 Mbit/s, średnio 0,62 rdzenia, pamięć streamera 196,2 MiB na końcu i szczyt 212 MiB | Lokalna wydajność generatora i toru transmisji w jednej próbie |
| [check-video.py, w. 88–127](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/scripts/windows/check-video.py) | Odczytuje strumień przez czas próby, do dekodera przekazuje pierwszych osiem jednostek i wymaga poprawnej próbki wyjściowej | Nie potwierdza dekodowania wszystkich 5406 klatek ani prezentacji na tablecie |
| [FramedVideoDecodeLoop](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/android/app/src/main/java/com/wbeam/stream/FramedVideoDecodeLoop.java) i [VideoFrameCounters](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/android/app/src/main/java/com/wbeam/stream/VideoFrameCounters.java) | Rozdzielone wejście, dekodowanie i prezentacja. Od API 34 zliczane są powiadomienia powierzchni. Starsze systemy liczą klatki przekazane do prezentacji | TB336FU spełnia wymaganie wersji. Powiadomienia mogą przychodzić seriami lub z opóźnieniem, co opisuje [dokumentacja Androida](https://developer.android.com/reference/android/media/MediaCodec.OnFrameRenderedListener) |
| Skrypt USB | Pilnuje kolejnych numerów próbek, zgodnego urządzenia, portu, uruchomienia, rozmiaru, generatora i średniej ≥58 FPS. Luki powyżej 3 s dyskwalifikują zwykłą próbę | Dodatkowo potwierdzić długość testu i obraz. Nazwa urządzenia służy wyłącznie jako pomoc w ustaleniu transportu |

Pola opóźnienia od źródła do ekranu mają ustawione `e2e_latency_available=false`. Wartość 0 w tych polach oznacza brak pomiaru. Nie da się na tej podstawie wyliczyć opóźnienia całkowitego przez sumowanie oddzielnych percentyli.

Do raportu dołączyć `recv_fps`, `decode_fps` i `present_fps` na wspólnej osi czasu. Gdy spada już odbiór, sprawdzić źródło, koder i transport. Gdy odbiór jest stabilny, a spada dekodowanie, sprawdzić kolejkę i dekoder. Gdy dekoder nadąża, a spada prezentacja, zbadać powierzchnię, stan aktywności i opóźnienia powiadomień. Każdą z tych hipotez trzeba potwierdzić pomiarem.

**Ryzyko pomiarowe.** Android liczy okna czasu przez `elapsedRealtime`, a [ClientMetricsSample, w. 66](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/android/app/src/main/java/com/wbeam/ClientMetricsSample.java) wystawia czas zegara systemowego. Skrypt waży FPS różnicami tych znaczników. Korekta zegara może unieważnić serię. Ponadto raportowanie pomija próbkę, jeśli poprzednie wysłanie trwa, a skrypt czyta ostatni dostępny wpis. Rozważyć przesyłanie długości okna z zegara monotonicznego i rosnących liczników klatek. Rozróżnić „za mało FPS” od „za mało danych do wyliczenia FPS”. Sprawdzać średnią przed zaokrągleniem.

## 5. Dotyk i wirtualny monitor

### #22. Dotyk na osobnej planszy

Obraz testowy wyłącza wejście w [panel.rs, w. 394–395](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/desktop/apps/desktop-egui/src/panel.rs). Do właściwej próby potrzebne są USB, osobna zgoda na przesłanie obrazu ekranu z planszą i zgoda na sterowanie. Dotyk można sprawdzić w Mirror przed uzyskaniem sterownika. Po uruchomieniu Extend powtórzyć testy wyboru właściwego monitora.

[Plansza](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/host/windows/display/touch-test.html) rejestruje dziewięć celów i liczniki kontaktów. Uruchomić ją na wydzielonym ekranie bez prywatnych okien, w pełnym ekranie przy powiększeniu przeglądarki 100%. Przed wyzerowaniem liczników zanotować stan. Samo trafienie w duży cel może ukryć systematyczne przesunięcie, dlatego zapisać też odchyłki X/Y.

| Próba | Oczekiwany wynik |
|---|---|
| 100%, 125%, 150%, 200% Windows, w każdej skali centrum, krawędzie i narożniki | Dziewięć trafień w każdym ustawieniu, brak powtarzalnego przesunięcia. Porównać również różne proporcje obrazu i czarne pasy |
| Monitor po lewej lub nad głównym, różne DPI, przeniesienie planszy | Brak dotyku na innym ekranie, poprawne przeliczenie ujemnych współrzędnych |
| Dwa palce, przecięcie trajektorii, podniesienie jednego, dłuższe nieruchome przytrzymanie | Osobne identyfikatory, prawidłowy szczyt liczby kontaktów, brak skoku drugiego palca i przedwczesnego puszczenia |
| Obrót tabletu i osobno Windows w trakcie gestu, w tym 180° przy niezmienionych wymiarach | Poprzedni gest wygasa. Po ponownym ustaleniu geometrii nowy gest trafia w oczekiwane miejsce. Sprawdzić 90° i 270° tam, gdzie tryb urządzenia pozwala |
| Utrata fokusu, Home, wygaszenie, zamknięcie aplikacji, Stop, zerwanie USB, zamknięcie panelu | Zero aktywnych kontaktów, brak niezamierzonego kliknięcia i dalszego ruchu po przywróceniu. Odróżnić ukrycie panelu do zasobnika od jego zakończenia |
| Kolejna sesja bez zaznaczenia zgody oraz próba przez Wi‑Fi | Brak wejścia. Ponowne zezwolenie działa tylko w odpowiedniej sesji USB |

[Android, w. 449–481](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/android/app/src/main/java/com/wbeam/MainActivity.java) anuluje gest na zdarzeniach cyklu życia. [Windows](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/host/rust/crates/wbeamd-streamer/src/input/windows/contacts.rs) ma limit 1 s bez nowego stanu kontaktów i odświeżanie co 100 ms. [Kod natywny, w. 260–289](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/host/rust/crates/wbeamd-streamer/src/input/windows/native.rs) interpretuje jeden z błędów anulowania jako możliwe wcześniejsze usunięcie kontaktów przez Windows. Dlatego sam brak błędu procesu nie rozstrzyga próby. W przypadku utraconego przechwycenia wskaźnika lub pozostawionego kontaktu zakończyć próbę, odwołać wejście, zachować ślad i odtworzyć usterkę przed dalszymi testami.

### #25. Podpisanie i uruchomienie sterownika

- Gotowe są DLL, INF, zgodny pełny PDB, lokalny CAT oraz CAB x64. Wcześniejsze `InfVerif /u /w /h` i `Inf2Cat` zakończyły się poprawnie, ostrzeżenie 2084 usunięto. Ponownie porównałem SHA‑256 CAB. Lokalny katalog nie przeszedł sprawdzania podpisu, zgodnie z oczekiwaniem dla tego pliku.
- Do przewidzianej ścieżki testowej potrzebny jest uprawniony wydawca z dostępem do programu sprzętowego Microsoftu i odpowiednim certyfikatem EV. W poprzednim przeglądzie lokalnym nie znaleziono użytecznego certyfikatu z kluczem prywatnym. Sprawdzić organizacyjny proces podpisywania, w tym możliwość podpisu poza tą maszyną. [Microsoft opisuje zgłoszenie CAB, zastąpienie katalogu i ograniczenia dystrybucji przez Windows Update](https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/code-signing-attestation).
- Po uprawnionym zgłoszeniu zachować zwrócony komplet osobno. [driver-submission.ps1](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/scripts/windows/driver-submission.ps1) z parametrem `-SignedDriver` sprawdza katalog i obie pozycje INF/DLL za pomocą [SignTool](https://learn.microsoft.com/en-us/windows-hardware/drivers/devtest/signtool). Zachować wynik, sumy plików i powiązanie z symbolami. W przypadku błędu wstrzymać instalację.
- Na wydzielonym komputerze x64, po zgodzie, zapisać konfigurację wyświetlaczy i stan zabezpieczeń. Przygotować ścieżkę usunięcia wyłącznie testowego urządzenia. Udostępnić instancję `Root\WayBeamDisplay`, sprawdzić załadowanie i `waybeam-display.exe --probe` po instalacji i ponownym uruchomieniu. Samo umieszczenie INF w magazynie sterowników nie tworzy urządzenia. Zabezpieczenia Windows pozostają włączone.
- ZIP i MSI dostarczają narzędzie komunikacji ze sterownikiem. Sterownik pozostaje oddzielny. Obsługa x86 została sprawdzona jako proces WOW64 na x64. Projekt ma tylko sterownik x64. Nie deklarować natywnego 32-bitowego Windows ani dostępności Extend zaraz po instalacji samego MSI.

### #26. Extend i przywracanie układu monitorów

[Driver, w. 128–150 i 193–214](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/host/windows/display/driver.cpp) zgłasza jeden tryb dla utworzonego monitora i ponawia nieudaną próbę odłączenia. [Helper, w. 87–109 i 209–235](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/host/windows/display/helper.cpp) czeka około 12 s na jednoznaczny ekran, a następnie co 250 ms kontroluje uchwyt, źródło i orientację. [Host](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/host/rust/crates/wbeamd-core/src/infra/display_backends/windows/virtual_monitor.rs) zarządza procesem pomocniczym. [Streamer, w. 22–35](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/host/rust/crates/wbeamd-streamer/src/capture/backend/windows.rs) używa WGC dla uchwytu monitora, a DXGI dla głównego ekranu lub indeksu. Te ścieżki wymagają odrębnych testów.

1. Przed startem zapisać listę aktywnych ścieżek, fizyczne ekrany, ekran główny, położenie, orientację, DPI, rozdzielczość i odświeżanie. Na dwóch ekranach umieścić różne oznaczenia. Wymagać jednego nowego niezależnego celu i wyłącznie jego treści na Androidzie.
2. Jeżeli cel jest wyłączony, sklonowany, niedostępny albo znika podczas uruchamiania, potwierdzić jednoznaczny błąd bez przełączenia na główny pulpit. Próbę braku sterownika wykonano lokalnie. Błędy po rzeczywistym utworzeniu celu są otwarte.
3. Zgodnie z obecną [instrukcją](WINDOWS.md) wykonać Stop → nowa rozdzielczość → Start, np. 1280×720 → 1920×1080 → 1280×720. Sprawdzić rozmiar Windows, obraz WBTP i mapowanie dotyku po zmianie. Osobno zmienić konfigurację w Windows podczas transmisji. Nadzór helpera nie porównuje wprost wymiarów. Płynnej zmiany trybu w trakcie sesji plan nie precyzuje.
4. Sprawdzić Stop, odłączenie urządzenia po upływie okresu oczekiwania, zakończenie serwera, błąd streamera oraz utratę procesu pomocniczego. Zmierzyć czas do zniknięcia celu w Windows. Sam koniec procesu nie dowodzi usunięcia ekranu. Po każdym przypadku porównać konfigurację monitorów z początkiem oraz ponowić Start.
5. Powtarzać tworzenie i usuwanie ponad liczbę czterech gniazd określoną w [protocol.h](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/host/windows/display/protocol.h). Obserwować, czy gniazda wracają do puli. Przy trwałym błędzie usuwania zachować dane diagnostyczne i zatrzymać kolejne próby. Sprawdzić, czy zmiany nie objęły pozostałych ekranów.

## 6. Dwa urządzenia, panel i wydanie

### #27. Dwa fizyczne urządzenia

Gdy będzie dostępny drugi Android, można zacząć od dwóch wzorców bez czekania na IddCx. Dla niezależnego dotyku obu stron potrzebne są dwie autoryzowane sesje USB z osobnymi ekranami testowymi lub jednoznacznie oznaczonymi celami. Zgoda na jednej karcie nie może włączać sterowania na drugiej.

| Krok | Dowód do zachowania |
|---|---|
| A 720p30, B 1080p60, następnie odwrócona kolejność startu | Dwa różne urządzenia, niezależne porty hosta, ten sam zestaw portów Androida na osobnych urządzeniach, właściwe rozmiary i widoczny ruch na obu |
| Stop A przy aktywnym B, potem fizycznie odłączyć A w nowej próbie | B ma ten sam strumień, port, ustawienia, ciągłość połączenia i prezentacji. Zapis B obejmuje czas przed zdarzeniem, zdarzenie i okres po nim |
| Ponownie podłączyć A i odwrócić role | B działa także podczas powrotu A. Wykluczyć przejęcie portu, opóźnione Stop, zmianę profilu lub przypisanie błędu do złej karty |
| Zmienić parametry jednej strony i wykonać gesty na obu planszach | Liczniki i wejście są przypisane właściwemu urządzeniu. Brak kontaktów po zatrzymaniu jednej ze stron |
| Obciążyć tor kodowania przy starcie drugiej sesji | Odnotować koder i zasoby obu strumieni. Ewentualna odmowa startu B nie powinna przerywać A. Odmowa nadal oznacza niezaliczony test dwóch urządzeń |

### EgUI. Pamięć i niewyjaśnione zamknięcie

| Wcześniejszy pomiar | Spoczynek | Podczas transmisji |
|---|---:|---:|
| x64 Preview z serwerem i atrapą ADB, sam panel | 63,9 MiB | 64,2 MiB |
| x86 standard z serwerem i atrapą ADB, sam panel | 60,2 MiB | 61,4 MiB |
| x64 egui, osobne porównanie bez hosta, ukryte okno, mediana 5 próbek | 119,7 MiB | brak pomiaru |
| Tauri w osobnym porównaniu, proces główny i 6 procesów WebView2 | 302,5 MiB | brak pomiaru |

Cel <100 MiB w spoczynku **nie został osiągnięty we wszystkich pomiarach**. W ostatnim porównaniu egui miało o 182,8 MiB mniejszą sumę zestawów roboczych niż drzewo Tauri, a jednocześnie przekroczyło cel o 19,7 MiB. Sam proces nadrzędny Tauri zajmował 21,1 MiB. Zsumowane zestawy robocze mogą wielokrotnie uwzględniać współdzielone strony. Tauri było zewnętrzną kopią z innym identyfikatorem i wyłączonymi elementami uniksowymi. Pięć próbek jednego uruchomienia nie dowodzi powtarzalności między startami. Rozrzut nie wystarcza do rozpoznania wycieku.

**Proponowana procedura pomiarowa.** Wybrać definicję podstawową przed pomiarem, np. zestaw roboczy panelu po minucie bez przesyłania obrazu, okno widoczne, jeden tablet i uruchomiony bezczynny serwer liczony osobno. Na tym samym komputerze, w tej samej rozdzielczości i DPI, odtworzyć też wariant bez hosta, zminimalizowany, w zasobniku oraz po 20 cyklach. Dla pięciu niezależnych startów każdego wariantu zebrać medianę, maksimum, trend i pamięć prywatną. Podawać osobno panel, procesy pomocnicze, host i streamer. Najpierw odtworzyć wariant 119,7 MiB, następnie profilować zależność od rozmiaru okna, tekstur i pamięci podręcznej oraz liczby odświeżeń.

**Zamknięcie panelu.** [diagnostics.rs](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/desktop/apps/desktop-egui/src/diagnostics.rs) wprowadza ślad cyklu życia i awarii Rust w `desktop-egui.log`. Dotychczas nie ma jednoznacznego zdarzenia ani zrzutu wskazującego pierwotną przyczynę. Test automatyczny kończy proces panelu technicznie, więc nie sprawdza jego naturalnego zamknięcia. Wykonać osobno start bez ADB, pojawienie się i zniknięcie urządzenia, ukrycie i przywrócenie z zasobnika, zmianę DPI, zakończenie hosta, zamknięcie w trakcie transmisji oraz zwykłe Quit. Skorelować czas, PID, kod wyjścia, końcówkę logu i zdarzenia Windows. Sprawdzić cofnięcie dotyku i odróżnić świadomie pozostawiony serwer od wycieku procesu. Brak ponownego wystąpienia należy opisać wraz z liczbą prób. Przyczyna pozostaje otwarta.

### Pakiety, MSI i odtwarzalność

**Potwierdzone.** Ponownie obliczyłem pięć sum SHA‑256 w `deliverables`. Oba ZIP, oba MSI i APK Preview są zgodne z wykazem. Wcześniejsze porównanie objęło 208 plików x64 i 197 x86. Dzienniki Windows Sandbox 10.0.19041 potwierdzają instalację, zastąpienie i usunięcie obu architektur. Instalatory miały różne ProductCode, ale w obu krokach wersję **0.1.3 → 0.1.3**, co dopuszcza [konfiguracja WiX](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/scripts/windows/installer/WayBeam.wxs). Kontrolowano pliki, wpis instalacji i skrót. Nie wykonano pełnego startu z zainstalowanego skrótu w tym środowisku.

**Do domknięcia przed przekazaniem wydania**

1. **Ujednolicić identyfikację.** [build.ps1, w. 33–38](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/scripts/windows/build.ps1) domyślnie buduje wersję z krótkiego HEAD. Wersja `0.1.3.2d2d8` i kod APK 1 nie odróżniają wszystkich lokalnych zmian. Zbudować z identyfikowalnego kompletu źródeł. Przechować manifest wersji, architektur, profili, zależności, identyfikatora źródeł i sum plików.
2. **Przypisać testy do właściwego panelu.** Zapisane `final-build-x64.log` i `final-build-x86.log` obejmują 169 testów hosta i streamera oraz 4 protokołu na architekturę. Pokazują też 17 testów panelu i jeden pominięty. Późniejszy przebieg z włączonym dodatkowym testem dał 18 na profil i architekturę według poprzedniego przebiegu, lecz wymaga utrwalenia obok końcowych plików. Porównanie `final\packages` z `deliverables` potwierdza identyczny serwer, streamer i helper. Prefiksy SHA‑256 panelu x64 zmieniły się z `DD0F2984B1A7` na `227005E79712`, a x86 z `2BA08808CA7F` na `64EC1F8C5350`. Powtórzyć i zarchiwizować testy panelu obu profili, pomiar pamięci i próbę uruchomienia na końcowych plikach.
3. **Zamknąć ścieżkę Androida.** Wcześniej po 116 testów standard i Preview, walidator odrzucił błędny pakiet, wersję, kod i podpis. Dostarczony APK Preview ma lokalny podpis debug. Windows ZIP/MSI są pakietami testowymi bez podpisu wydawcy. Domyślne uruchomienie wybiera standard, a zestaw do prób zawiera osobny APK Preview. Opisać oddzielnie start obu profili, źródło zgodnego standardowego APK i wymagania ADB. [package.ps1, w. 83–85](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/scripts/windows/package.ps1) sprawdza istnienie opcjonalnego pliku APK. Dodać kontrolę wariantu już przy pakowaniu, aby nie pomylić aplikacji przed instalacją.
4. **Sprawdzić wydanie na czystym systemie.** Przy kolejnym rzeczywistym numerze wersji przeprowadzić aktualizację starsza → nowsza, sprawdzić start ze skrótu na zwykłym koncie, działanie bez SDK programisty, komunikat przy braku ADB i start z udokumentowanymi wymaganiami. Zweryfikować zachowanie ustawień użytkownika, wpis autostartu po odinstalowaniu oraz brak pozostawionych usług i procesów. Przetestować zmianę x86 ↔ x64, jeśli będzie wspierana. To rozszerzenie dotychczasowej próby instalacyjnej.
5. **Powiązać automatyzację z wydaniem.** [Workflow](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/.github/workflows/windows-egui.yml) jest ręczny i składa Windows x64/x86. W dostępnych wynikach brak potwierdzenia przebiegu w GitHub Actions. Dodać zapis pełnych raportów, testów obu profili, Androida, walidacji APK i skryptów pomiarowych. Fizyczne obserwacje przechowywać w osobnym protokole odbioru. Przed dystrybucją sprawdzić kompletność instrukcji i informacji o dołączonych bibliotekach zgodnie z [PACKAGING.md](https://github.com/ppotepa/WBeam/blob/e433ee43ac8b097b17da5137bd7838e40cc39a38/scripts/windows/PACKAGING.md). Po końcowym podpisaniu i przepakowaniu ponownie obliczyć sumy rzeczywiście przekazywanych plików.

## 7. Zalecana kolejność dalszych prac

| Kolejność | Zadanie | Zależność i kryterium zakończenia |
|---|---|---|
| 1 · teraz | Naprawić decyzję o zaliczeniu odzyskiwania i rozdzielić tryb szybkiego sprawdzenia od odbioru | Bez sprzętu. Testy z sekcji 2.1 muszą wykrywać brak obrazu przed i po zaniku, drugą awarię i sam brak próbki |
| 2 · teraz | Zlokalizować przestój przy uruchamianiu H.264 i sprawdzić przejście na kolejny koder | Bez Androida. Odtwarzalny test awarii, czysty Stop po błędzie, pełne logi i ponowna seria uruchomień x64 oraz kontrola x86 |
| 3 · teraz | Rozbudować atrapę ADB i przypadki z opóźnionymi wiadomościami | Bez sprzętu. Alias, zniknięcie jednego urządzenia, niepewna rezerwacja, konflikt portu i nowe uruchomienie na tym samym porcie mają jednoznaczne wyniki |
| 4 · równolegle | Odtworzyć pamięć i zamknięcie egui, zapisać komplet testów na właściwej paczce | Bez tabletu. Powtarzalny protokół, porównywalne wyniki, status przyczyny zamknięcia i zgodny manifest |
| 5 · pierwszy odbiór sprzętowy | Preview na TB336FU, wzorzec przez Wi‑Fi, krótki zanik i oddzielny restart | Potrzebna zgoda na instalację i dostępność urządzenia. Bez udostępniania treści pulpitu. Po zaliczeniu #15 można podnieść stan do 84% |
| 6 · po podłączeniu USB | 1080p60, stabilność, cykle, ponowne połączenie, potem plansza dotyku | Do wzorca wystarczy autoryzowany transport i Preview. Plansza wymaga zgody na obraz ekranu i dotyk. Rozliczyć #14 i #22 oddzielnie |
| 7 · zainicjować równolegle z 1–4 | Ustalić wydawcę sterownika, przygotować podpisany zwrot i komputer do prób | Czas oczekiwania na podpis jest niezależny od prac nad Androidem. Instalacja dopiero po weryfikacji i zgodzie. Najpierw #25, później #26 |
| 8 · po uzyskaniu drugiego urządzenia | Przeprowadzić #27, po poprawkach powtórzyć testy na ostatecznych plikach | Dwa wzorce można sprawdzać niezależnie od Extend. Pełny wynik wymaga również kontroli wejścia oraz niezależnego odbioru po odłączeniu |
| 9 · przed wydaniem | Powtórzyć przegląd zmian, zamrozić zestaw plików i upewnić się, że instrukcja działa od zera | Wszystkie sześć wyników, wyjaśnione odstępstwa przekrojowe, test regresyjny dla każdej potwierdzonej usterki oraz zgodne wersje i sumy |

Najkrótsza droga do kolejnego potwierdzonego wyniku to naprawa weryfikatora, kontrola powtarzalności startu i próba B. Największą zewnętrzną zależnością dla pełnego zakresu jest ścieżka wydawca → podpisany sterownik → komputer testowy → Extend. Sama dostępność drugiego urządzenia nie skraca tej ścieżki. Nie wyznaczam daty zakończenia przy braku terminu podpisu i prób sprzętowych.

**Minimalny zapis pojedynczej próby** obejmuje identyfikator testu, wersję i skrót pliku, architekturę, sprzęt, profil, transport, port, uruchomienie sesji, ustawienia rzeczywiste, znacznik czasu zdarzenia, oczekiwany i zaobserwowany wynik, stan po zakończeniu, osobną obserwację obrazu oraz ścieżkę do surowego logu. Oznaczać oddzielnie wynik pozytywny, błąd działania, niewystarczające dane i próbę niewykonaną.

## 8. Gdzie znaleźć dowody

Poniższe ścieżki są lokalne dla tego stanowiska. Katalogiem bazowym dla tabeli jest `E:\Build\WBeam\win-egui-validation\other`.

| Ścieżka względem katalogu bazowego | Zawartość |
|---|---|
| `deliverables\` | Zestaw do prób, po jednym ZIP i MSI na architekturę, rozpakowane katalogi, osobny `wbeam-winegui.apk`, `SHA256SUMS.txt` i instrukcja |
| `audit\telemetry.py` i `audit\telemetry.log` | Dziewięć prób logiki odbioru na syntetycznej osi czasu |
| `audit\isolation.py` i `audit\isolation.log` | Restart bez natychmiastowego Start, późniejsze wznowienie oraz nieudany kolejny start po 45 s |
| `audit\dual.py`, `audit\dual.log` i `audit\load.csv` | Równoczesny odbiór, Stop jednego klienta i próbki obciążenia GPU z udanej próby. Brak równoważnego zapisu GPU dla wcześniejszej awarii |
| `reports\cycles-x64.log` i `reports\1080p60.log` | Udana seria 20 cykli i 90 s lokalnego NVENC |
| `reports\recovery-x64-preview.log` i `reports\validation-x86-standard.log` | Wcześniejsza próba restartu i dwóch klientów oraz kontrola x86 standard |
| `reports\idle.csv` i `final-smoke-x64-preview.log` | Porównanie pamięci oraz oddzielny pomiar panelu x64 podczas wcześniejszej serii |
| `reports\final-build-x64.log`, `reports\final-build-x86.log` i `reports\apk-tests.log` | Raporty budowy i kontroli APK z zastrzeżeniem dotyczącym nowszego panelu |
| `reports\run.log` i `sandbox-d583a9ef-1c98-4c26-b045-a0012bdc9700\reports\` | Podsumowanie oraz sześć szczegółowych logów MSI |
| `driver\WayBeamDisplay-unsigned.cab` i `driver\SHA256SUMS.txt` | Materiał do procesu podpisania. Nie instalować jako gotowego wydania |

Raporty jednostkowe Androida znajdują się w `E:\Build\WBeam\win-android\gradle\stage-ef401c7e\android\app\build\reports\tests\testDebugUnitTest\index.html` oraz `E:\Build\WBeam\win-android\gradle\stage-e35f2f9c\android\app\build\reports\tests\testDebugUnitTest\index.html`. Pełne symbole sterownika znajdują się w `E:\Build\WBeam\win-egui-touch\other\x64\symbols\WayBeamDisplay.pdb`.

Próby w `audit` to pomocnicze eksperymenty wykonane poza repozytorium. Do stałego zestawu regresji przenieść scenariusze i oczekiwane wyniki po przeglądzie. Obecny raport nie zmienia działania aplikacji ani stanu listy kontrolnej.
