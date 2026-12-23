// Records what Qt's QSettings does, as fixtures for crates/mr-config/tests/qsettings.rs.
// Usage: qsettings-oracle <output directory>
#include <QtCore>

static QRandomGenerator rng(20261223);

static QJsonObject describe(const QVariant &value)
{
    switch (value.typeId())
    {
    case QMetaType::UnknownType:
        return {{"type", "invalid"}};
    case QMetaType::QString:
        return {{"type", "string"}, {"value", value.toString()}};
    case QMetaType::QByteArray:
        return {{"type", "bytes"}, {"hex", QString::fromLatin1(value.toByteArray().toHex())}};
    case QMetaType::QStringList:
    case QMetaType::QVariantList:
        {
            QJsonArray items;
            for (const QVariant &item : value.toList())
                items.append(describe(item));
            return {{"type", "list"}, {"items", items}};
        }
    case QMetaType::QVariantHash:
        {
            QJsonObject entries;
            const QVariantHash hash = value.toHash();
            for (auto it = hash.cbegin(); it != hash.cend(); ++it)
                entries[it.key()] = QString::number(it.value().toLongLong());
            return {{"type", "hash"}, {"entries", entries}};
        }
    default:
        return {{"type", "opaque"}, {"name", QString::fromLatin1(value.typeName())}};
    }
}

static QJsonObject describe(const QSettings &settings)
{
    QJsonObject entries;
    for (const QString &key : settings.allKeys())
    {
        // Qt lists keys such as "a//b" but cannot look them up.
        if (!key.split('/').contains(QString()))
            entries[key] = describe(settings.value(key));
    }
    return entries;
}

static QString randomText(const QStringList &alphabet, int maximum)
{
    QString text;
    for (int i = rng.bounded(maximum + 1); i > 0; --i)
        text += alphabet[rng.bounded(alphabet.size())];
    return text;
}

static QVariant randomValue()
{
    static const QStringList alphabet {"a", "F", "0", "9", " ", "  ", ",", ";", "=", "\"", "\\", "/", "%", "@", "(", ")", "[", "]", "#",
        "\t", "\n", "\r", "\a", "\b", "\f", "\v", QString(QChar(0)), QString(QChar(1)), QString(QChar(0x1F)), QString(QChar(0x7F)),
        QString(QChar(0x85)), QString(QChar(0xE9)), QString(QChar(0x4E2D)), QString::fromUcs4(U"\U0001F600"), "@ByteArray(", "@Invalid()", "@Variant("};
    switch (rng.bounded(10))
    {
    case 0:
        {
            QByteArray bytes;
            for (int i = rng.bounded(12); i > 0; --i)
                bytes += char(rng.bounded(256));
            return bytes;
        }
    case 1:
        {
            QVariantHash hash;
            for (int i = rng.bounded(4); i > 0; --i)
                hash[QStringLiteral("Key%1").arg(rng.bounded(100))] = qlonglong(rng.generate64());
            return hash;
        }
    case 2:
    case 3:
        {
            QStringList list;
            for (int i = rng.bounded(5); i > 0; --i)
                list += randomText(alphabet, 5);
            return list;
        }
    default:
        return randomText(alphabet, 9);
    }
}

static void save(const QString &path, const QByteArray &bytes)
{
    QFile file {path};
    if (!file.open(QIODevice::WriteOnly) || (file.write(bytes) != bytes.size()))
        qFatal("cannot write %s", qUtf8Printable(path));
}

int main(int argc, char **argv)
{
    if (argc != 2)
        qFatal("usage: qsettings-oracle <output directory>");
    const QString out = QString::fromLocal8Bit(argv[1]) + '/';

    // What Qt writes for known values, and how it reads the same file back.
    {
        const QString path = out + "written.conf";
        QFile::remove(path);
        static const QStringList keyAlphabet {"a", "Z", "5", "_", "-", ".", " ", "%", "\\", "=", "[", "]", "\"", ";", QString(QChar(0xE9)), QString(QChar(0x4E2D)), "U"};
        {
            QSettings settings {path, QSettings::IniFormat};
            for (int i = 0; i < 1500; ++i)
            {
                static const QStringList sections {"", "General/", "general/", "BitTorrent/", "Web UI/", "Section/Sub/"};
                settings.setValue(sections[i % sections.size()] + "k" + QString::number(i) + "_" + randomText(keyAlphabet, 4), randomValue());
            }
            settings.setValue("Stats/AllStats", QVariantHash {{"AlltimeDL", qlonglong(123456789012)}, {"AlltimeUL", qlonglong(987654321)}});
        }
        QFile file {path};
        if (!file.open(QIODevice::ReadOnly))
            qFatal("cannot reopen written.conf");
        QTemporaryDir directory;
        save(directory.filePath("copy.conf"), file.readAll());
        const QSettings copy {directory.filePath("copy.conf"), QSettings::IniFormat};
        save(out + "written.json", QJsonDocument(describe(copy)).toJson(QJsonDocument::Indented));
    }

    // How Qt reads arbitrary, often malformed, input.
    {
        static const QList<QByteArray> tokens {"a", "F", "7", "0", " ", "\t", ",", ", ", ";", "=", "\"", "\\", "\\\\", "\\\"", "\\x41", "\\x4", "\\x", "\\xe9", "\\x20ac",
            "\\101", "\\0", "\\n", "\\t", "\\q", "\\?", "\\\n", "\\\r\n", "\n", "\r\n", "\r", "\nk=", "\n[s]\nk=", "\n[General]\n", "\n[%General]\n", "\n[a%20b\\c]\n", "[", "]",
            "%20", "%U4E2D", "%2", "%zz", "/", "@", "@@", "@Invalid()", "@ByteArray(ab)", "@ByteArray(", ")", "@String(x)", "@Size(1 2)", "@Rect(1 2 3 4)", "\xC3\xA9", "\xE4\xB8\xAD"};
        QTemporaryDir directory;
        QByteArray lines;
        for (int i = 0; i < 4000; ++i)
        {
            QByteArray input = (rng.bounded(4) == 0) ? "" : "key=";
            for (int n = rng.bounded(1, 9); n > 0; --n)
                input += tokens[rng.bounded(tokens.size())];
            const QString path = directory.filePath(QString::number(i));
            save(path, input);
            const QSettings settings {path, QSettings::IniFormat};
            const QJsonObject entries = describe(settings);
            lines += QJsonDocument({{"input", QString::fromLatin1(input.toHex())}, {"entries", entries}}).toJson(QJsonDocument::Compact) + '\n';
        }
        save(out + "read.jsonl", lines);
    }
    return 0;
}
