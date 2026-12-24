<!-- docs-source: README.md@8f9ef5d0814c -->
<picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/banner-dark.svg"><img alt="LMA: Live Meeting Assistant" src="assets/readme/banner-light.svg"></picture>

<p align="center">Живые субтитры звонка и ответы по одной клавише, в панели, которой нет в демонстрации экрана.</p>

<p align="center">
  <a href="https://github.com/paranoica/live-meeting-assistant/releases"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/button-0-ru-dark.svg"><img alt="Скачать" src="assets/readme/button-0-ru-light.svg"></picture></a>
  <a href="docs/stealth.md"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/button-1-ru-dark.svg"><img alt="Что проверено" src="assets/readme/button-1-ru-light.svg"></picture></a>
  <a href="docs/privacy.md"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/button-2-ru-dark.svg"><img alt="Приватность" src="assets/readme/button-2-ru-light.svg"></picture></a>
  <a href="https://livemeetingassistant.vercel.app"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/button-3-ru-dark.svg"><img alt="Сайт" src="assets/readme/button-3-ru-light.svg"></picture></a>
</p>

<p align="center">
  <a href="https://github.com/paranoica/live-meeting-assistant#readme"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/lang-en-off-dark.svg"><img alt="English" src="assets/readme/lang-en-off-light.svg"></picture></a>
  <picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/lang-ru-on-dark.svg"><img alt="Русский" src="assets/readme/lang-ru-on-light.svg"></picture>
</p>

<p align="center"><picture><source media="(prefers-reduced-motion: reduce)" srcset="assets/readme/panel.webp"><img src="assets/readme/live.webp" width="760" alt="В субтитрах появляется вопрос, затем под ним пишется ответ."></picture></p>

Панель не попадает в демонстрацию экрана на Windows, macOS и [некоторых окружениях Linux](#где-панель-скрыта).

## Что внутри

<table>
<tr>
<td width="50%" valign="top"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/solve-dark.webp"><img src="assets/readme/solve-light.webp" alt="Задача с экрана, решённая в панели запросом SQL."></picture></td>
<td width="50%" valign="top"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/models-dark.webp"><img src="assets/readme/models-light.webp" alt="Настройки: провайдеры по порядку и локальная модель."></picture></td>
</tr>
<tr>
<td valign="top">

**Задачи с экрана.** «Решить» делает снимок экрана и разбирает код, тестовый вопрос или ошибку на нём.

</td>
<td valign="top">

**Любая модель.** Claude, OpenAI, Gemini, DeepSeek, Grok, свой сервер или локальная модель через [Ollama](https://ollama.com).

</td>
</tr>
</table>

- Ответы учитывают ваше резюме, документы и то, что уже сказали на звонке.
- Для каждой компании можно завести свой профиль.
- Панель может быть узкой колонкой под камерой или суфлёром, который идёт за вашей речью.
- Каждый звонок остаётся в истории на вашем диске.

## На телефоне или планшете

Те же субтитры и ответы открываются на любом устройстве в вашей сети. Включите страницу в настройках и
отсканируйте QR-код.

<p align="center"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/dev-dark.webp"><img src="assets/readme/dev-light.webp" width="838" alt="Ноутбук со встречей на экране, рядом планшет и телефон с субтитрами и ответом."></picture></p>

Другое устройство не может попасть в демонстрацию экрана. Оно выручает там, где панель видна.

## Где панель скрыта

| Система | Панель, когда вы показываете весь экран |
|---|---|
| Windows 10 (2004) и 11 | скрыта |
| macOS 14.4 и новее | скрыта |
| KDE Plasma 6.6 и новее | скрыта |
| GNOME с [патчем Mutter](apps/mutter-patch) | скрыта |
| Hyprland с [плагином](apps/hyprland-plugin) | скрыта |
| GNOME без патча, старая Plasma, другие окружения | **видна**, откройте страницу на телефоне |

Перед важным звонком нажмите **Проверить скрытность** в настройках.

## Установка

| Система | Скачать |
|---|---|
| Windows 10 и 11 | [`.exe`](https://github.com/paranoica/live-meeting-assistant/releases) |
| macOS 14.4 и новее, Apple silicon | [`arm64.dmg`](https://github.com/paranoica/live-meeting-assistant/releases) |
| macOS 14.4 и новее, Intel | [`x86_64.dmg`](https://github.com/paranoica/live-meeting-assistant/releases) |
| Debian 13 | [`.deb`](https://github.com/paranoica/live-meeting-assistant/releases) |
| Fedora 44 и новее | [`.rpm`](https://github.com/paranoica/live-meeting-assistant/releases) |

На Ubuntu 24.04 и 26.04:

```sh
sudo add-apt-repository ppa:paranoica/sidepanel
sudo apt install sidepanel mutter
```

На Arch и CachyOS программа ставится из AUR:

```sh
yay -S sidepanel-git
```

При первом запуске Windows и macOS покажут предупреждение, потому что у сборок нет платного сертификата.
Что нажать, описано в [инструкции по установке](docs/install.md), а [инструкция на сайте](https://livemeetingassistant.vercel.app/guide)
показывает каждый шаг в картинках.

В списке программ, заголовках окон и запросах разрешений программа называется **sidepanel**. Это
нейтральное имя для мест, которые могут увидеть другие.

## Первый звонок

1. Настройки откроются на вкладке **Установка**. Скачайте модели речи, около 1,3 ГБ.
2. На вкладке **Модели** вставьте ключ одного провайдера или выберите локальную модель и включите её.
3. На вкладке **Ответы и промпты** выберите вид звонка и добавьте резюме.
4. Нажмите <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>O</kbd>, чтобы начать слушать.
5. Нажмите <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>Space</kbd>, когда нужен ответ.

Час собеседования на DeepSeek стоит примерно от $0.02 до $0.05. Распознавание речи и локальные модели бесплатны.

## Клавиши

| Клавиши | Действие |
|---|---|
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>O</kbd> | Начать слушать или поставить на паузу |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>Space</kbd> | Ответить на последний вопрос |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>S</kbd> | Решить задачу на экране |

На macOS ответ вызывает <kbd>Ctrl</kbd>+<kbd>Option</kbd>+<kbd>/</kbd>.

<details>
<summary>Все 12 клавиш</summary>
<br>

| Клавиши | Действие |
|---|---|
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>Space</kbd> | Подсказка: ответить на последний вопрос |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>S</kbd> | Решить задачу на экране |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>D</kbd> | Добавить снимок к следующему решению |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>I</kbd> | Написать свой вопрос |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>V</kbd> | Показать или скрыть панель |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>G</kbd> | Фокус: нажимать, двигать и растягивать панель |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>J</kbd> | Следующий режим чтения |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>O</kbd> | Начать слушать или поставить на паузу |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>N</kbd> | Новый разговор |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>=</kbd> / <kbd>-</kbd> | Крупнее, мельче |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>]</kbd> / <kbd>[</kbd> | Плотнее, прозрачнее |
| <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>,</kbd> | Настройки |

Любую клавишу можно сменить в настройках.

</details>

## Приватность

<picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/flow-ru-dark.svg"><img src="assets/readme/flow-ru-light.svg" alt="Микрофон и звук звонка превращаются в текст на вашем компьютере. Текст уходит языковой модели только по запросу."></picture>

Речь превращается в текст на вашем компьютере, звук никуда не отправляется. Текст разговора уходит
провайдеру, когда вы просите ответ, или на каждый вопрос, если включён автоматический режим. «Решить»
отправляет ещё и снимок экрана, если это не выключено.

Нет ни аккаунта, ни нашего сервера, ни телеметрии. Ключи лежат в системном хранилище. Всё, что хранится и
отправляется, перечислено на [странице о приватности](docs/privacy.md).

## Ограничения

- Это не невидимость. GPU Screen Recorder, OBS с захватом KMS и некоторые программы прокторинга читают
  картинку ниже уровня рабочего стола и видят панель.
- Система показывает, что микрофон занят. На GNOME 51 этот значок можно
  [скрыть по желанию](docs/install.md#hide-the-microphone-icon-on-gnome).
- Распознаются английская и русская речь.
- KDE Plasma и Hyprland проверены захватом экрана, но не на звонке. macOS проверена на виртуальной машине.
- На запись или расшифровку звонка может понадобиться согласие остальных, а некоторые собеседования и
  экзамены запрещают любую помощь. Проверить это нужно вам.

## Документация

<p align="center">
  <a href="docs/install.md"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/doc-install-ru-dark.svg"><img src="assets/readme/doc-install-ru-light.svg" alt="Установка: все системы и разрешения"></picture></a>
  <a href="docs/stealth.md"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/doc-stealth-ru-dark.svg"><img src="assets/readme/doc-stealth-ru-light.svg" alt="Скрытие: как прячется, тесты и границы"></picture></a>
  <a href="docs/configuration.md"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/doc-configuration-ru-dark.svg"><img src="assets/readme/doc-configuration-ru-light.svg" alt="Настройка: модели, файлы, команды"></picture></a>
  <a href="docs/privacy.md"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/doc-privacy-ru-dark.svg"><img src="assets/readme/doc-privacy-ru-light.svg" alt="Приватность: что хранится и что уходит"></picture></a>
  <a href="docs/development.md"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/readme/doc-development-ru-dark.svg"><img src="assets/readme/doc-development-ru-light.svg" alt="Разработка: устройство кода и тесты"></picture></a>
</p>

Эти страницы на английском.

## Лицензия

AGPL-3.0-or-later, текст в файле [LICENSE](LICENSE). Патчи Mutter распространяются под GPL-2.0-or-later, как и сам
Mutter. Шрифты Inter и IBM Plex Mono под лицензией SIL Open Font License.
