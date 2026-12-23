//! The string table: every text for the user, in English, Ukrainian and
//! Polish. A text that is missing in one language does not compile.
//!
//! The logs on the serial console are for developers and stay English.

/// The language of the texts and the locale the host is told.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Locale {
    #[default]
    EnUs,
    EnGb,
    UkUa,
    PlPl,
}

impl Locale {
    pub const ALL: [Locale; 4] = [Locale::EnUs, Locale::EnGb, Locale::UkUa, Locale::PlPl];

    /// As in `terminal.toml` and on the kernel's command line.
    pub fn code(self) -> &'static str {
        match self {
            Locale::EnUs => "en_US",
            Locale::EnGb => "en_GB",
            Locale::UkUa => "uk_UA",
            Locale::PlPl => "pl_PL",
        }
    }

    pub fn from_code(code: &str) -> Option<Locale> {
        Self::ALL.into_iter().find(|l| l.code() == code)
    }

    /// The value of `LANG` for the host.
    pub fn lang(self) -> &'static str {
        match self {
            Locale::EnUs => "en_US.UTF-8",
            Locale::EnGb => "en_GB.UTF-8",
            Locale::UkUa => "uk_UA.UTF-8",
            Locale::PlPl => "pl_PL.UTF-8",
        }
    }

    pub fn strings(self) -> &'static Strings {
        match self {
            Locale::EnUs | Locale::EnGb => &EN,
            Locale::UkUa => &UK,
            Locale::PlPl => &PL,
        }
    }
}

pub struct Strings {
    pub waiting_for_network: &'static str,
    /// Followed by the host.
    pub connecting: &'static str,
    /// Followed by the host.
    pub name_not_found: &'static str,
    pub could_not_connect: &'static str,
    pub connection_lost: &'static str,
    /// The network stays off.
    pub no_random: &'static str,
    /// The host is not one we can or may talk to.
    pub not_compatible: &'static str,
    /// The connection is ended because of what the host sent.
    pub protocol_error: &'static str,
    /// Followed by the fingerprint.
    pub new_host_key: &'static str,
    /// The keys are Y and N in every language; on the Ukrainian layout the
    /// key at the place of Y is accepted as well.
    pub accept_host_key: &'static str,
    /// Followed by the fingerprint.
    pub host_key_changed: &'static str,
    /// After it, for a key that only the terminal's memory has.
    pub host_key_forget: &'static str,
    /// After it, for a key on the SD card. Followed by the file and the line.
    pub host_key_replace: &'static str,
    /// Followed by the fingerprint, the file and the line.
    pub host_key_revoked: &'static str,
    /// Followed by the reason.
    pub host_key_not_saved: &'static str,
    /// Followed by `user@host: `.
    pub password: &'static str,
    pub wrong_password: &'static str,
    pub login_refused: &'static str,
    pub password_expired: &'static str,
    /// Followed by the name of the key's file and a colon.
    pub passphrase: &'static str,
    pub wrong_passphrase: &'static str,
    /// It takes seconds.
    pub key_unlocking: &'static str,
    /// Why the user's key cannot be used. After the name of its file.
    pub key_damaged: &'static str,
    pub key_other_type: &'static str,
    pub key_other_cipher: &'static str,
    pub no_session: &'static str,
    /// Followed by what the host says.
    pub host_says: &'static str,
    pub cancelled: &'static str,
    pub session_closed: &'static str,
    pub reconnect: &'static str,
    /// Makes a key, or shows the public part of the one that is there.
    pub own_key: &'static str,
    /// Followed by the public key. The file is named in the text.
    pub key_exists: &'static str,
    pub key_saved: &'static str,
    /// Followed by the reason.
    pub key_not_saved: &'static str,
    /// Followed by what is typed, which is not shown.
    pub key_new_passphrase: &'static str,
    pub key_passphrase_again: &'static str,
    pub key_passphrases_differ: &'static str,
    /// Y or N, as for the host's key.
    pub key_no_passphrase: &'static str,
    /// It takes seconds.
    pub key_making: &'static str,
    /// Between the file's name and a number.
    pub settings_line: &'static str,
    pub settings_unreadable: &'static str,
    pub settings_not_understood: &'static str,
    /// Followed by the section.
    pub settings_unknown_section: &'static str,
    /// This and the next three are followed by the setting's name.
    pub settings_unknown_key: &'static str,
    pub settings_wrong_value: &'static str,
    pub settings_twice: &'static str,
    pub settings_missing: &'static str,
    /// Followed by how many.
    pub settings_more: &'static str,
    /// Why a file on the SD card could not be read or saved.
    pub card_missing: &'static str,
    pub card_no_volume: &'static str,
    pub card_full: &'static str,
    pub card_read_only: &'static str,
    pub card_damaged: &'static str,
    pub card_failed: &'static str,
    pub file_missing: &'static str,
    pub file_too_large: &'static str,
}

const EN: Strings = Strings {
    waiting_for_network: "Waiting for the network...",
    connecting: "Connecting to",
    name_not_found: "No address found for",
    could_not_connect: "The host does not answer.",
    connection_lost: "The connection was lost.",
    no_random: "The random number generator has failed. No secure connection is possible.",
    not_compatible: "The host does not offer a connection that is secure enough.",
    protocol_error: "The connection was ended because of an error:",
    new_host_key: "This host is not known yet. The fingerprint of its key:",
    accept_host_key: "Is it the right one? Y: yes, N: no",
    host_key_changed: "WARNING: the key of this host has changed! Someone may be pretending to be the host. The connection is blocked. The new fingerprint:",
    host_key_forget: "If you know why it changed: switch the terminal off and on again, and it will ask about the new key.",
    host_key_replace: "If you know why it changed, remove the old key: on a computer, delete this line from the file on the SD card, then connect again:",
    host_key_revoked: "WARNING: this key of the host is marked as revoked. The connection is blocked. The fingerprint:",
    host_key_not_saved: "The key was not saved, so the terminal will ask about it again after it was switched off:",
    password: "Password for",
    wrong_password: "The host did not accept that.",
    login_refused: "The host does not accept any way to log in that is available here.",
    password_expired: "The password has expired. Change it on the host first.",
    passphrase: "Passphrase (empty: log in without the key) for",
    wrong_passphrase: "That is not the passphrase.",
    key_unlocking: "Unlocking the key...",
    key_damaged: "this is not a key, or the file is damaged.",
    key_other_type: "only Ed25519 keys can be used.",
    key_other_cipher: "the key is encrypted in a way that is not supported. On a computer, run: ssh-keygen -p -Z chacha20-poly1305@openssh.com -f id_ed25519",
    no_session: "The host refused to open a session.",
    host_says: "The host says:",
    cancelled: "Cancelled.",
    session_closed: "The session has ended.",
    reconnect: "Enter: connect again",
    own_key: "K: SSH key of this terminal",
    key_exists: "There is a key on the SD card. This line belongs in ~/.ssh/authorized_keys on the host:",
    key_saved: "The key was saved on the SD card. Add this line to ~/.ssh/authorized_keys on the host; it is also in the file id_ed25519.pub:",
    key_not_saved: "The key was not saved:",
    key_new_passphrase: "Passphrase for a new key (empty: none):",
    key_passphrase_again: "The same passphrase again:",
    key_passphrases_differ: "These were not the same.",
    key_no_passphrase: "Without a passphrase anyone who has the SD card can log in with the key. Make it like that? (Y/N)",
    key_making: "Making the key...",
    settings_line: "line",
    settings_unreadable: "the file cannot be read. The defaults are used.",
    settings_not_understood: "this line is not understood.",
    settings_unknown_section: "unknown section:",
    settings_unknown_key: "unknown setting:",
    settings_wrong_value: "this value is not possible, the default is used:",
    settings_twice: "set before, the first value counts:",
    settings_missing: "a setting is missing:",
    settings_more: "More problems in the settings:",
    card_missing: "there is no SD card.",
    card_no_volume: "the SD card has no FAT32 volume.",
    card_full: "the SD card is full.",
    card_read_only: "the file is marked as read only.",
    card_damaged: "the files on the SD card are damaged. Check it on a computer.",
    card_failed: "the SD card does not work.",
    file_missing: "there is no such file.",
    file_too_large: "the file is too large.",
};

const UK: Strings = Strings {
    waiting_for_network: "Очікування мережі...",
    connecting: "З'єднання з",
    name_not_found: "Не знайдено адреси для",
    could_not_connect: "Хост не відповідає.",
    connection_lost: "З'єднання втрачено.",
    no_random: "Генератор випадкових чисел несправний. Безпечне з'єднання неможливе.",
    not_compatible: "Хост не пропонує достатньо безпечного з'єднання.",
    protocol_error: "З'єднання завершено через помилку:",
    new_host_key: "Цей хост ще не відомий. Відбиток його ключа:",
    accept_host_key: "Він правильний? Y: так, N: ні",
    host_key_changed: "УВАГА: ключ цього хоста змінився! Хтось може видавати себе за нього. З'єднання заблоковано. Новий відбиток:",
    host_key_forget: "Якщо ви знаєте, чому він змінився: вимкніть і знову ввімкніть термінал, і він запитає про новий ключ.",
    host_key_replace: "Якщо ви знаєте, чому він змінився, видаліть старий ключ: на комп'ютері зітріть цей рядок із файлу на SD-карті й з'єднайтеся знову:",
    host_key_revoked: "УВАГА: цей ключ хоста позначено як відкликаний. З'єднання заблоковано. Відбиток:",
    host_key_not_saved: "Ключ не збережено, тож після вимкнення термінал запитає про нього знову:",
    password: "Пароль для",
    wrong_password: "Хост цього не прийняв.",
    login_refused: "Хост не приймає жодного з доступних тут способів входу.",
    password_expired: "Термін дії пароля минув. Спершу змініть його на хості.",
    passphrase: "Парольна фраза (порожня: увійти без ключа) для",
    wrong_passphrase: "Це не та парольна фраза.",
    key_unlocking: "Розблокування ключа...",
    key_damaged: "це не ключ, або файл пошкоджено.",
    key_other_type: "можна використовувати лише ключі Ed25519.",
    key_other_cipher: "ключ зашифровано способом, який не підтримується. На комп'ютері виконайте: ssh-keygen -p -Z chacha20-poly1305@openssh.com -f id_ed25519",
    no_session: "Хост відмовився відкрити сеанс.",
    host_says: "Повідомлення хоста:",
    cancelled: "Скасовано.",
    session_closed: "Сеанс завершено.",
    reconnect: "Enter: з'єднатися знову",
    own_key: "K: SSH-ключ цього термінала",
    key_exists: "На SD-карті є ключ. Цей рядок має бути у файлі ~/.ssh/authorized_keys на хості:",
    key_saved: "Ключ збережено на SD-карті. Додайте цей рядок до ~/.ssh/authorized_keys на хості; він є також у файлі id_ed25519.pub:",
    key_not_saved: "Ключ не збережено:",
    key_new_passphrase: "Парольна фраза для нового ключа (порожня: без неї):",
    key_passphrase_again: "Та сама фраза ще раз:",
    key_passphrases_differ: "Фрази не збігаються.",
    key_no_passphrase: "Без парольної фрази кожен, хто має SD-карту, зможе увійти з цим ключем. Створити такий? (Y/N)",
    key_making: "Створення ключа...",
    settings_line: "рядок",
    settings_unreadable: "не вдалося прочитати файл. Використано типові значення.",
    settings_not_understood: "незрозумілий рядок.",
    settings_unknown_section: "невідомий розділ:",
    settings_unknown_key: "невідоме налаштування:",
    settings_wrong_value: "неможливе значення, використано типове:",
    settings_twice: "вже задано раніше, діє перше значення:",
    settings_missing: "бракує налаштування:",
    settings_more: "Інших проблем у налаштуваннях:",
    card_missing: "немає SD-карти.",
    card_no_volume: "на SD-карті немає розділу FAT32.",
    card_full: "на SD-карті немає місця.",
    card_read_only: "файл позначено лише для читання.",
    card_damaged: "файлову систему SD-карти пошкоджено. Перевірте її на комп’ютері.",
    card_failed: "SD-карта не працює.",
    file_missing: "такого файлу немає.",
    file_too_large: "файл завеликий.",
};

const PL: Strings = Strings {
    waiting_for_network: "Czekam na sieć...",
    connecting: "Łączenie z",
    name_not_found: "Nie znaleziono adresu dla",
    could_not_connect: "Host nie odpowiada.",
    connection_lost: "Połączenie zostało utracone.",
    no_random: "Generator liczb losowych nie działa. Bezpieczne połączenie jest niemożliwe.",
    not_compatible: "Host nie oferuje wystarczająco bezpiecznego połączenia.",
    protocol_error: "Połączenie zakończono z powodu błędu:",
    new_host_key: "Ten host nie jest jeszcze znany. Odcisk jego klucza:",
    accept_host_key: "Czy jest właściwy? Y: tak, N: nie",
    host_key_changed: "UWAGA: klucz tego hosta się zmienił! Ktoś może się pod niego podszywać. Połączenie zostało zablokowane. Nowy odcisk:",
    host_key_forget: "Jeśli wiesz, dlaczego się zmienił: wyłącz i włącz terminal, a zapyta o nowy klucz.",
    host_key_replace: "Jeśli wiesz, dlaczego się zmienił, usuń stary klucz: na komputerze skasuj ten wiersz z pliku na karcie SD i połącz się ponownie:",
    host_key_revoked: "UWAGA: ten klucz hosta jest oznaczony jako unieważniony. Połączenie zostało zablokowane. Odcisk:",
    host_key_not_saved: "Klucz nie został zapisany, więc po wyłączeniu terminal zapyta o niego ponownie:",
    password: "Hasło dla",
    wrong_password: "Host tego nie przyjął.",
    login_refused: "Host nie przyjmuje żadnego z dostępnych tu sposobów logowania.",
    password_expired: "Hasło wygasło. Najpierw zmień je na hoście.",
    passphrase: "Hasło (puste: logowanie bez klucza) do klucza",
    wrong_passphrase: "To nie jest hasło do tego klucza.",
    key_unlocking: "Odblokowywanie klucza...",
    key_damaged: "to nie jest klucz albo plik jest uszkodzony.",
    key_other_type: "można używać tylko kluczy Ed25519.",
    key_other_cipher: "klucz jest zaszyfrowany w sposób, który nie jest obsługiwany. Na komputerze uruchom: ssh-keygen -p -Z chacha20-poly1305@openssh.com -f id_ed25519",
    no_session: "Host odmówił otwarcia sesji.",
    host_says: "Komunikat hosta:",
    cancelled: "Anulowano.",
    session_closed: "Sesja zakończona.",
    reconnect: "Enter: połącz ponownie",
    own_key: "K: klucz SSH tego terminala",
    key_exists: "Na karcie SD jest klucz. Ten wiersz powinien być w pliku ~/.ssh/authorized_keys na hoście:",
    key_saved: "Klucz zapisano na karcie SD. Dodaj ten wiersz do ~/.ssh/authorized_keys na hoście; jest też w pliku id_ed25519.pub:",
    key_not_saved: "Klucz nie został zapisany:",
    key_new_passphrase: "Hasło do nowego klucza (puste: bez hasła):",
    key_passphrase_again: "To samo hasło jeszcze raz:",
    key_passphrases_differ: "Hasła się różnią.",
    key_no_passphrase: "Bez hasła każdy, kto ma kartę SD, może zalogować się tym kluczem. Utworzyć taki? (Y/N)",
    key_making: "Tworzenie klucza...",
    settings_line: "wiersz",
    settings_unreadable: "nie można odczytać pliku. Użyto wartości domyślnych.",
    settings_not_understood: "niezrozumiały wiersz.",
    settings_unknown_section: "nieznana sekcja:",
    settings_unknown_key: "nieznane ustawienie:",
    settings_wrong_value: "niemożliwa wartość, użyto domyślnej:",
    settings_twice: "ustawione już wcześniej, liczy się pierwsza wartość:",
    settings_missing: "brakuje ustawienia:",
    settings_more: "Innych problemów w ustawieniach:",
    card_missing: "brak karty SD.",
    card_no_volume: "na karcie SD nie ma partycji FAT32.",
    card_full: "karta SD jest pełna.",
    card_read_only: "plik jest tylko do odczytu.",
    card_damaged: "system plików na karcie SD jest uszkodzony. Sprawdź ją na komputerze.",
    card_failed: "karta SD nie działa.",
    file_missing: "nie ma takiego pliku.",
    file_too_large: "plik jest za duży.",
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_lead_back_to_their_locale() {
        for l in Locale::ALL {
            assert_eq!(Locale::from_code(l.code()), Some(l));
            assert_eq!(l.lang().strip_suffix(".UTF-8"), Some(l.code()));
        }
        assert_eq!(Locale::from_code("de_DE"), None);
    }
}
