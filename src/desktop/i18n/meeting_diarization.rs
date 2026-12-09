//! Labs › Tell meeting speakers apart, Labs › Remember meeting speakers, and
//! Meetings pane speaker-rename strings.
//!
//! Not yet reviewed by native speakers, like their neighbouring tables.

/// Columns: Polish, Chinese (Simplified), Japanese, German, Spanish, Ukrainian.
#[rustfmt::skip]
pub(super) const TRANSLATIONS: &[(&str, [&str; 6])] = &[
    ("Tell meeting speakers apart", ["Rozróżniaj mówców na spotkaniach", "区分会议中的说话人", "会議の話者を聞き分ける", "Meeting-Sprecher unterscheiden", "Distinguir hablantes en reuniones", "Розрізняти мовців на зустрічах"]),
    ("Separate remote speakers in meeting transcripts by voice using a local model", ["Oddzielaj zdalnych mówców w transkrypcjach spotkań na podstawie głosu, używając lokalnego modelu", "使用本地模型按声音区分会议转录中的远程说话人", "ローカルモデルを使って、会議の文字起こしでリモートの話者を声で区別します", "Trennt entfernte Sprecher in Meeting-Transkripten anhand der Stimme mit einem lokalen Modell", "Separa a los hablantes remotos en las transcripciones de reuniones por voz usando un modelo local", "Розділяє віддалених мовців у розшифровках зустрічей за голосом за допомогою локальної моделі"]),
    ("Remember meeting speakers", ["Zapamiętuj mówców ze spotkań", "记住会议说话人", "会議の話者を記憶する", "Meeting-Sprecher merken", "Recordar hablantes de reuniones", "Запам'ятовувати мовців зустрічей"]),
    ("Speakers", ["Mówcy", "说话人", "話者", "Sprecher", "Hablantes", "Мовці"]),
    ("Rename speaker", ["Zmień nazwę mówcy", "重命名说话人", "話者の名前を変更", "Sprecher umbenennen", "Renombrar hablante", "Перейменувати мовця"]),
    ("Confirm {}", ["Potwierdź: {}", "确认 {}", "{} を確認", "{} bestätigen", "Confirmar {}", "Підтвердити {}"]),
    ("Save the voiceprints of people you name in your meetings on this computer, and recognize or suggest them in later meetings", ["Zapisuj na tym komputerze próbki głosu osób, które nazwiesz na spotkaniach, i rozpoznawaj lub proponuj je na kolejnych spotkaniach", "将你在会议中命名的人的声纹保存在本机，并在之后的会议中识别或推荐他们", "会議で名前を付けた人の声紋をこのコンピュータに保存し、以降の会議でその人を認識または提案します", "Speichert Stimmprofile der Personen, die du in Meetings benennst, auf diesem Computer und erkennt oder schlägt sie in späteren Meetings vor", "Guarda en este ordenador las huellas de voz de las personas que nombras en tus reuniones y reconócelas o sugiérelas en reuniones posteriores", "Зберігати на цьому комп'ютері відбитки голосу людей, яких ви називаєте на зустрічах, і розпізнавати або пропонувати їх на наступних зустрічах"]),
    ("Speakers may not be fully told apart: some speaker models were still downloading", ["Mówcy mogą nie być w pełni rozróżnieni: część modeli mówców wciąż się pobierała", "说话人可能未被完全区分：部分说话人模型仍在下载", "話者を完全には聞き分けられていない可能性があります：一部の話者モデルがまだダウンロード中でした", "Sprecher sind möglicherweise nicht ganz unterschieden: Einige Sprechermodelle wurden noch geladen", "Puede que los hablantes no se hayan distinguido del todo: algunos modelos de hablantes aún se estaban descargando", "Мовців могло бути розрізнено не повністю: деякі моделі мовців ще завантажувалися"]),
    ("Speakers not told apart: something went wrong", ["Nie rozróżniono mówców: coś poszło nie tak", "未区分说话人：出了点问题", "話者を聞き分けていません：問題が発生しました", "Sprecher nicht unterschieden: Etwas ist schiefgelaufen", "No se distinguió a los hablantes: algo salió mal", "Мовців не розрізнено: сталася помилка"]),
    ("Speakers not told apart: Hex stopped twice while working on this meeting", ["Nie rozróżniono mówców: Hex dwa razy przerwał pracę nad tym spotkaniem", "未区分说话人：Hex 在处理此会议时停止了两次", "話者を聞き分けていません：この会議の処理中に Hex が 2 回停止しました", "Sprecher nicht unterschieden: Hex wurde bei diesem Meeting zweimal unterbrochen", "No se distinguió a los hablantes: Hex se detuvo dos veces mientras procesaba esta reunión", "Мовців не розрізнено: Hex двічі зупинявся під час обробки цієї зустрічі"]),
    ("This call had as many voices as Hex can tell apart, or more. One speaker may be several people, so their voices aren't saved.", ["W tej rozmowie było tyle głosów, ile Hex potrafi rozróżnić, lub więcej. Jeden mówca może być kilkoma osobami, więc ich głosy nie są zapisywane.", "此通话中的声音数量达到或超过了 Hex 能区分的上限。一个说话人可能是多个人，因此不会保存他们的声音。", "この通話の声の数は、Hex が聞き分けられる上限以上でした。1 人の話者が複数の人の可能性があるため、声は保存されません。", "In diesem Anruf gab es so viele Stimmen, wie Hex unterscheiden kann, oder mehr. Ein Sprecher kann mehrere Personen sein, daher werden ihre Stimmen nicht gespeichert.", "En esta llamada hubo tantas voces como Hex puede distinguir, o más. Un hablante puede ser varias personas, así que sus voces no se guardan.", "У цьому дзвінку було стільки голосів, скільки Hex може розрізнити, або більше. Один мовець може бути кількома людьми, тому їхні голоси не зберігаються."]),
    ("Voice not saved: too little clear speech", ["Nie zapisano głosu: za mało wyraźnej mowy", "未保存声音：清晰语音太少", "声は保存されていません：はっきりした発話が少なすぎます", "Stimme nicht gespeichert: zu wenig klare Sprache", "Voz no guardada: muy poca habla clara", "Голос не збережено: замало чіткого мовлення"]),
    ("Voice not saved: it sounds different from the one saved under this name", ["Nie zapisano głosu: brzmi inaczej niż ten zapisany pod tą nazwą", "未保存声音：与此名称下已保存的声音不同", "声は保存されていません：この名前で保存済みの声と異なります", "Stimme nicht gespeichert: Sie klingt anders als die unter diesem Namen gespeicherte", "Voz no guardada: suena distinta de la guardada con este nombre", "Голос не збережено: він відрізняється від збереженого під цим іменем"]),
    ("Voice not saved: the recording is gone", ["Nie zapisano głosu: nagrania już nie ma", "未保存声音：录音已不存在", "声は保存されていません：録音がもうありません", "Stimme nicht gespeichert: Die Aufnahme ist nicht mehr vorhanden", "Voz no guardada: la grabación ya no existe", "Голос не збережено: запису вже немає"]),
    ("Save voice anyway", ["Zapisz głos mimo to", "仍然保存声音", "それでも声を保存", "Stimme trotzdem speichern", "Guardar la voz de todos modos", "Усе одно зберегти голос"]),
    ("Downloading the speaker models…", ["Pobieranie modeli mówców…", "正在下载说话人模型…", "話者モデルをダウンロードしています…", "Sprechermodelle werden geladen…", "Descargando los modelos de hablantes…", "Завантаження моделей мовців…"]),
    ("The speaker models didn't download. Hex tries again in a minute.", ["Nie udało się pobrać modeli mówców. Hex spróbuje ponownie za minutę.", "说话人模型未能下载。Hex 将在一分钟后重试。", "話者モデルをダウンロードできませんでした。Hex は 1 分後にもう一度試します。", "Die Sprechermodelle wurden nicht geladen. Hex versucht es in einer Minute erneut.", "Los modelos de hablantes no se descargaron. Hex lo intentará de nuevo en un minuto.", "Моделі мовців не завантажилися. Hex спробує знову за хвилину."]),
];

pub(super) const FRENCH: &[(&str, &str)] = &[
    (
        "Tell meeting speakers apart",
        "Distinguer les intervenants en réunion",
    ),
    (
        "Separate remote speakers in meeting transcripts by voice using a local model",
        "Séparez les intervenants distants dans les transcriptions de réunion à la voix avec un modèle local",
    ),
    (
        "Remember meeting speakers",
        "Mémoriser les intervenants de réunion",
    ),
    ("Speakers", "Intervenants"),
    ("Rename speaker", "Renommer l'intervenant"),
    ("Confirm {}", "Confirmer {}"),
    (
        "Save the voiceprints of people you name in your meetings on this computer, and recognize or suggest them in later meetings",
        "Enregistrez sur cet ordinateur les empreintes vocales des personnes que vous nommez dans vos réunions, et reconnaissez-les ou proposez-les dans les réunions suivantes",
    ),
    (
        "Speakers may not be fully told apart: some speaker models were still downloading",
        "Intervenants peut-être pas entièrement distingués : certains modèles d'intervenants étaient encore en téléchargement",
    ),
    (
        "Speakers not told apart: something went wrong",
        "Intervenants non distingués : un problème est survenu",
    ),
    (
        "Speakers not told apart: Hex stopped twice while working on this meeting",
        "Intervenants non distingués : Hex s'est arrêté deux fois pendant le traitement de cette réunion",
    ),
    (
        "This call had as many voices as Hex can tell apart, or more. One speaker may be several people, so their voices aren't saved.",
        "Cet appel comptait autant de voix que Hex peut en distinguer, ou plus. Un intervenant peut être plusieurs personnes, leurs voix ne sont donc pas enregistrées.",
    ),
    (
        "Voice not saved: too little clear speech",
        "Voix non enregistrée : trop peu de parole claire",
    ),
    (
        "Voice not saved: it sounds different from the one saved under this name",
        "Voix non enregistrée : elle diffère de celle enregistrée sous ce nom",
    ),
    (
        "Voice not saved: the recording is gone",
        "Voix non enregistrée : l'enregistrement n'existe plus",
    ),
    ("Save voice anyway", "Enregistrer la voix quand même"),
    (
        "Downloading the speaker models…",
        "Téléchargement des modèles d'intervenants…",
    ),
    (
        "The speaker models didn't download. Hex tries again in a minute.",
        "Les modèles d'intervenants n'ont pas pu être téléchargés. Hex réessaiera dans une minute.",
    ),
];

pub(super) const PORTUGUESE: &[(&str, &str)] = &[
    (
        "Tell meeting speakers apart",
        "Diferenciar quem fala nas reuniões",
    ),
    (
        "Separate remote speakers in meeting transcripts by voice using a local model",
        "Separe quem fala remotamente nas transcrições de reunião pela voz usando um modelo local",
    ),
    (
        "Remember meeting speakers",
        "Lembrar participantes das reuniões",
    ),
    ("Speakers", "Participantes"),
    ("Rename speaker", "Renomear participante"),
    ("Confirm {}", "Confirmar {}"),
    (
        "Save the voiceprints of people you name in your meetings on this computer, and recognize or suggest them in later meetings",
        "Guarde neste computador as impressões vocais das pessoas que nomeia nas suas reuniões e reconheça-as ou sugira-as em reuniões seguintes",
    ),
    (
        "Speakers may not be fully told apart: some speaker models were still downloading",
        "Os oradores podem não ter sido totalmente distinguidos: alguns modelos de oradores ainda estavam a ser transferidos",
    ),
    (
        "Speakers not told apart: something went wrong",
        "Participantes não diferenciados: algo deu errado",
    ),
    (
        "Speakers not told apart: Hex stopped twice while working on this meeting",
        "Participantes não diferenciados: o Hex parou duas vezes enquanto processava esta reunião",
    ),
    (
        "This call had as many voices as Hex can tell apart, or more. One speaker may be several people, so their voices aren't saved.",
        "Esta chamada teve tantas vozes quantas o Hex consegue diferenciar, ou mais. Um participante pode ser várias pessoas, então as vozes não são salvas.",
    ),
    (
        "Voice not saved: too little clear speech",
        "Voz não salva: pouca fala clara",
    ),
    (
        "Voice not saved: it sounds different from the one saved under this name",
        "Voz não salva: ela soa diferente da que está salva com este nome",
    ),
    (
        "Voice not saved: the recording is gone",
        "Voz não salva: a gravação não existe mais",
    ),
    ("Save voice anyway", "Salvar a voz mesmo assim"),
    (
        "Downloading the speaker models…",
        "Baixando os modelos de falantes…",
    ),
    (
        "The speaker models didn't download. Hex tries again in a minute.",
        "Os modelos de falantes não foram baixados. O Hex tentará de novo em um minuto.",
    ),
];

pub(super) const RUSSIAN: &[(&str, &str)] = &[
    (
        "Tell meeting speakers apart",
        "Различать говорящих на встречах",
    ),
    (
        "Separate remote speakers in meeting transcripts by voice using a local model",
        "Разделять удалённых говорящих в расшифровках встреч по голосу с помощью локальной модели",
    ),
    (
        "Remember meeting speakers",
        "Запоминать говорящих на встречах",
    ),
    ("Speakers", "Говорящие"),
    ("Rename speaker", "Переименовать говорящего"),
    ("Confirm {}", "Подтвердить {}"),
    (
        "Save the voiceprints of people you name in your meetings on this computer, and recognize or suggest them in later meetings",
        "Сохранять на этом компьютере голосовые отпечатки людей, которых вы называете на встречах, и узнавать или предлагать их на следующих встречах",
    ),
    (
        "Speakers may not be fully told apart: some speaker models were still downloading",
        "Говорящие могли быть различены не полностью: некоторые модели говорящих ещё загружались",
    ),
    (
        "Speakers not told apart: something went wrong",
        "Говорящие не различены: что-то пошло не так",
    ),
    (
        "Speakers not told apart: Hex stopped twice while working on this meeting",
        "Говорящие не различены: Hex дважды останавливался при обработке этой встречи",
    ),
    (
        "This call had as many voices as Hex can tell apart, or more. One speaker may be several people, so their voices aren't saved.",
        "В этом звонке было столько голосов, сколько Hex может различить, или больше. Один говорящий может быть несколькими людьми, поэтому их голоса не сохраняются.",
    ),
    (
        "Voice not saved: too little clear speech",
        "Голос не сохранён: слишком мало чёткой речи",
    ),
    (
        "Voice not saved: it sounds different from the one saved under this name",
        "Голос не сохранён: он отличается от сохранённого под этим именем",
    ),
    (
        "Voice not saved: the recording is gone",
        "Голос не сохранён: записи больше нет",
    ),
    ("Save voice anyway", "Всё равно сохранить голос"),
    (
        "Downloading the speaker models…",
        "Загрузка моделей говорящих…",
    ),
    (
        "The speaker models didn't download. Hex tries again in a minute.",
        "Модели говорящих не загрузились. Hex попробует снова через минуту.",
    ),
];

pub(super) const HUNGARIAN: &[(&str, &str)] = &[
    (
        "Tell meeting speakers apart",
        "Beszélők megkülönböztetése megbeszéléseken",
    ),
    (
        "Separate remote speakers in meeting transcripts by voice using a local model",
        "Elkülöníti a távoli beszélőket a megbeszélések átiratában hang alapján, helyi modellel",
    ),
    (
        "Remember meeting speakers",
        "Megbeszélés beszélőinek megjegyzése",
    ),
    ("Speakers", "Beszélők"),
    ("Rename speaker", "Beszélő átnevezése"),
    ("Confirm {}", "{} megerősítése"),
    (
        "Save the voiceprints of people you name in your meetings on this computer, and recognize or suggest them in later meetings",
        "Mentse ezen a számítógépen a megbeszéléseken megnevezett személyek hangmintáit, és ismerje fel vagy javasolja őket a későbbi megbeszéléseken",
    ),
    (
        "Speakers may not be fully told apart: some speaker models were still downloading",
        "Lehet, hogy a beszélők nincsenek teljesen megkülönböztetve: néhány beszélőmodell még töltődött le",
    ),
    (
        "Speakers not told apart: something went wrong",
        "A beszélők nincsenek megkülönböztetve: valami hiba történt",
    ),
    (
        "Speakers not told apart: Hex stopped twice while working on this meeting",
        "A beszélők nincsenek megkülönböztetve: a Hex kétszer leállt a megbeszélés feldolgozása közben",
    ),
    (
        "This call had as many voices as Hex can tell apart, or more. One speaker may be several people, so their voices aren't saved.",
        "Ebben a hívásban annyi hang volt, amennyit a Hex meg tud különböztetni, vagy több. Egy beszélő több ember is lehet, ezért a hangjuk nem lesz mentve.",
    ),
    (
        "Voice not saved: too little clear speech",
        "A hang nincs mentve: túl kevés tiszta beszéd",
    ),
    (
        "Voice not saved: it sounds different from the one saved under this name",
        "A hang nincs mentve: másként szól, mint az ezen a néven mentett",
    ),
    (
        "Voice not saved: the recording is gone",
        "A hang nincs mentve: a felvétel már nincs meg",
    ),
    ("Save voice anyway", "Hang mentése mégis"),
    (
        "Downloading the speaker models…",
        "A beszélőmodellek letöltése…",
    ),
    (
        "The speaker models didn't download. Hex tries again in a minute.",
        "A beszélőmodellek letöltése nem sikerült. A Hex egy perc múlva újra megpróbálja.",
    ),
];

pub(super) const TURKISH: &[(&str, &str)] = &[
    (
        "Tell meeting speakers apart",
        "Toplantı konuşmacılarını ayırt et",
    ),
    (
        "Separate remote speakers in meeting transcripts by voice using a local model",
        "Yerel bir model kullanarak toplantı dökümlerindeki uzak konuşmacıları sese göre ayırın",
    ),
    (
        "Remember meeting speakers",
        "Toplantı konuşmacılarını hatırla",
    ),
    ("Speakers", "Konuşmacılar"),
    ("Rename speaker", "Konuşmacıyı yeniden adlandır"),
    ("Confirm {}", "{} onayla"),
    (
        "Save the voiceprints of people you name in your meetings on this computer, and recognize or suggest them in later meetings",
        "Toplantılarda adlandırdığınız kişilerin ses izlerini bu bilgisayara kaydedin ve sonraki toplantılarda onları tanıyın veya önerin",
    ),
    (
        "Speakers may not be fully told apart: some speaker models were still downloading",
        "Konuşmacılar tam olarak ayırt edilmemiş olabilir: bazı konuşmacı modelleri hâlâ indiriliyordu",
    ),
    (
        "Speakers not told apart: something went wrong",
        "Konuşmacılar ayırt edilmedi: bir sorun oluştu",
    ),
    (
        "Speakers not told apart: Hex stopped twice while working on this meeting",
        "Konuşmacılar ayırt edilmedi: Hex bu toplantıyı işlerken iki kez durdu",
    ),
    (
        "This call had as many voices as Hex can tell apart, or more. One speaker may be several people, so their voices aren't saved.",
        "Bu aramada Hex'in ayırt edebildiği kadar veya daha fazla ses vardı. Bir konuşmacı birden fazla kişi olabilir, bu yüzden sesleri kaydedilmez.",
    ),
    (
        "Voice not saved: too little clear speech",
        "Ses kaydedilmedi: çok az net konuşma var",
    ),
    (
        "Voice not saved: it sounds different from the one saved under this name",
        "Ses kaydedilmedi: bu adla kayıtlı sesten farklı",
    ),
    (
        "Voice not saved: the recording is gone",
        "Ses kaydedilmedi: kayıt artık yok",
    ),
    ("Save voice anyway", "Sesi yine de kaydet"),
    (
        "Downloading the speaker models…",
        "Konuşmacı modelleri indiriliyor…",
    ),
    (
        "The speaker models didn't download. Hex tries again in a minute.",
        "Konuşmacı modelleri indirilemedi. Hex bir dakika sonra yeniden deneyecek.",
    ),
];
