# Wireless Monitor для Linux (niri/biri + Luch + PipeWire)

Беспроводной HDMI + звук (вывод и микрофон) + клавомышь с минимальными правками `luch-linux`.

## Архитектура

- **Видео + вывод звука + клавомышь**: `luchd` (сервер) ↔ два инстанса `luch-recv` (клиент, по одному fullscreen-окну на каждый монитор).
  - `Client-2K` (`2560x1440@240`): видео + вывод звука + ввод (клавомышь).
  - `Client-FHD` (`1920x1080@75`): видео + ввод (звук заглушен через `LUCH_RECV_AUDIO_SINK=fakesink`, чтобы не двоился).
  - На сервере `luchd` автоматически создаёт два виртуальных монитора `LUCH-<ip>-<id>` через `biri` (`niri-virtual`) и инжектит ввод через `/dev/uinput` с учётом геометрии `niri msg -j outputs`.
- **Микрофон (клиент → сервер)**: нативный PipeWire RTP (`module-rtp-sink` → `module-rtp-source`, UDP 47900, ~15 мс, без правок Luch). На сервере появляется виртуальный микрофон **Wireless Monitor Microphone**.

### Какие минимальные правки внесены в `luch-linux` (~69 строк)

1. `luch-recv`: добавлен флаг `--display WxH[@Hz]` (`media.rs`, `player.rs`, `control.rs`, `main.rs`), чтобы каждый инстанс репортил точное разрешение/герцовку своего монитора в `hw.display`.
2. `luchd`: в `mirror.rs` имена виртуальных выходов `niri-virtual` сделаны уникальными на каждый receiver (`LUCH-<ip>-<id>`), чтобы два монитора на одном клиентском ПК не конфликтовали, а частота берётся из `display.refresh` с ограничением `LUCH_MAX_FPS` (по умолчанию `60`).

---

## Быстрая сборка (`build.sh`)

В корне репозитория есть единый сборочный скрипт `../build.sh`, который сам клонирует `luch-linux` (и `biri` для сервера), применяет патч `luch-linux-wireless-monitor.patch` и собирает нужные бинарники:

```bash
# На сервере (сборка luchd, luchctl, biri + опционально --install для установки biri/uinput/firewall):
./build.sh server --install

# На клиенте (сборка только luch-recv):
./build.sh client

# AIO GUI-приложение на fiber (gpui-mobile-components):
./build.sh gui
# Запуск: ./wireless-monitor-gui/target/release/wireless-monitor-gui

# Всё сразу:
./build.sh all
```

---

## 1. Настройка сервера (этот ПК: Fedora Asahi + niri/biri)

### 1.1. Установить `biri` (форк `niri` с виртуальными мониторами)
Соберите и установите [barrulus/biri](https://github.com/barrulus/biri) как замену `niri` (или бинарник `biri` в `PATH`).
Обёртка `bin/niri-virtual` автоматически подхватывает `biri` или `niri` (можно задать `NIRI_VIRTUAL_BIN=/path/to/biri`).

### 1.2. Права на `/dev/uinput` (для клавомыши)
```bash
sudo cp server/99-luch-uinput.rules /etc/udev/rules.d/
sudo usermod -aG input "$USER"
sudo modprobe uinput
sudo udevadm control --reload-rules && sudo udevadm trigger --name-match=uinput
# После этого перелогиньтесь (или newgrp input)
```

### 1.3. Файрвол на сервере (Fedora firewalld)
```bash
# Для PipeWire RTP микрофона (входящий UDP 47900 с клиента)
sudo firewall-cmd --add-port=47900/udp --permanent
sudo firewall-cmd --reload
```
*(Для Luch видео/звука/ввода открывать порты на сервере не требуется — `luchd` инициирует исходящие соединения, а ввод идёт обратно в тот же UDP-поток.)*

---

## 2. Настройка клиента (второй ПК: Linux niri или KDE Plasma)

### 2.1. Сборка `luch-recv` на клиенте
Скопируйте каталог `luch-linux` (или патч `git diff` из `luch-linux`) на клиентский ПК и соберите только приёмник:
```bash
cargo build --release --locked -p luch-recv
# Бинарник: target/release/luch-recv
```

### 2.2. Правила окон (чтобы каждый монитор открывался fullscreen на своём экране)
- **Если на клиенте `niri`**: добавьте правила из `client/niri-window-rules.kdl` в `~/.config/niri/config.kdl`, подставив имена выходов из `niri msg outputs`.
- **Если на клиенте KDE Plasma**: *Параметры системы → Управление окнами → Правила окон → Добавить новое*:
  1. Окно `luch-recv-2k` (класс/заголовок содержит `luch-recv-2k`): **Экран** = `0` (2K 240Hz, Принудительно), **Полноэкранный режим** = `Да` (Принудительно).
  2. Окно `luch-recv-fhd` (класс/заголовок содержит `luch-recv-fhd`): **Экран** = `1` (FHD 75Hz, Принудительно), **Полноэкранный режим** = `Да` (Принудительно).

### 2.3. Файрвол на клиенте
Разрешите mDNS (`5353/udp`) и входящие порты `luch-recv` (TCP `47800`, `47802` и динамический порт второго инстанса — проще всего разрешить трафик с IP сервера в локальной сети).

---

## 3. Запуск

1. **На клиенте** (укажите IP сервера):
   ```bash
   LUCH_RECV_BIN=/path/to/luch-recv ./client/wireless-monitor-client.sh start 192.168.1.X
   ```
   При **первом** запуске на сервере при подключении `luchctl` спросит 6-значный код спаривания — он появится в уведомлении на клиенте и в логах `$XDG_RUNTIME_DIR/wireless-monitor-client/mon-*.log`. После первого спаривания переподключение автоматическое.

2. **На сервере**:
   ```bash
   ./server/wireless-monitor-server.sh start
   ```
   При первом вводе с клавиатуры/мыши клиента на сервере появится уведомление *"May Client-2K control this computer?"* — нажмите **Always** (один раз для `Client-2K` и один раз для `Client-FHD`).

3. **Раскладка виртуальных мониторов на сервере (`niri`)**:
   ```bash
   niri msg outputs
   # Например, поставить FHD слева от 2K:
   niri msg output LUCH-... position set 0 0
   niri msg output LUCH-... position set 1920 0
   ```

4. **Выбор микрофона на сервере**:
   В настройках звука или через `wpctl status` / `wpctl set-default <ID>` выберите **Wireless Monitor Microphone**.

5. **Остановка**:
   ```bash
   ./server/wireless-monitor-server.sh stop
   ./client/wireless-monitor-client.sh stop
   ```

---

## Полезные настройки

- **Повысить герцовку виртуальных мониторов**: по умолчанию на сервере стоит `LUCH_MAX_FPS=60` (оптимально для CPU-кодирования на Apple M1). Для 75/120/240 Гц:
  ```bash
  LUCH_MAX_FPS=75 ./server/wireless-monitor-server.sh start
  ```
- **Несжатый звук PCM (меньше задержка по LAN)**:
  ```bash
  AUDIO_MODE="--prefer-pcm" ./client/wireless-monitor-client.sh start 192.168.1.X
  ```
- **Отпустить/вернуть захват ввода в окне `luch-recv`**: `Ctrl+Alt+Esc`.
