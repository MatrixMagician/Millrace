// Writes or prints a .rssrules file, as "Export..." and "Import..." of the RSS downloader do.
// Usage: rules-file write <new file>
//        rules-file print <file>
#include <QtCore>

int main(int argc, char **argv)
{
    if (argc != 3)
        qFatal("usage: rules-file write|print <file>");
    QFile file {QString::fromLocal8Bit(argv[2])};
    if (qstrcmp(argv[1], "print") == 0)
    {
        if (!file.open(QIODevice::ReadOnly))
            qFatal("cannot read the file");
        QDataStream in {&file};
        in.setVersion(QDataStream::Qt_4_5);
        QVariantHash rules;
        in >> rules;
        if (in.status() != QDataStream::Ok)
            qFatal("invalid data");
        // Unlike a hash, a map has an order.
        QVariantMap sorted;
        for (auto it = rules.cbegin(); it != rules.cend(); ++it)
        {
            const QVariantHash rule = it.value().toHash();
            QVariantMap fields;
            for (auto field = rule.cbegin(); field != rule.cend(); ++field)
                fields[field.key()] = QVariantList {QString::fromLatin1(field.value().typeName()), field.value()};
            sorted[it.key()] = fields;
        }
        QTextStream(stdout) << QJsonDocument::fromVariant(sorted).toJson();
        return 0;
    }

    if (!file.open(QIODevice::WriteOnly | QIODevice::NewOnly))
        qFatal("cannot create the file");
    const QDate day {2026, 12, 1};
    const QTime time {10, 0, 1, 2};
    const QVariantHash full {{"name", "Full \u00e9"}, {"must_contain", "one|two"}, {"must_not_contain", "three"},
        {"save_path", "/rules/full"}, {"affected_feeds", QStringList {"http://a.example/1.xml", "http://b.example/2.xml"}},
        {"enabled", true}, {"category_assigned", "old"}, {"use_regex", true}, {"add_paused", 2},
        {"episode_filter", "1x2;"}, {"last_match", QDateTime(day, time, QTimeZone::UTC)}, {"ignore_days", 3}};
    const QVariantHash plain {{"name", "Plain"}, {"must_contain", ""}, {"must_not_contain", QString()}, {"save_path", ""},
        {"affected_feeds", QStringList {}}, {"enabled", false}, {"category_assigned", ""}, {"use_regex", false},
        {"add_paused", 0}, {"episode_filter", ""}, {"last_match", QDateTime {}}, {"ignore_days", 0}};
    const QVariantHash offset {{"name", "Offset"}, {"enabled", true},
        {"last_match", QDateTime(day, time, QTimeZone::fromSecondsAheadOfUtc(7200))}};
    QDataStream out {&file};
    out.setVersion(QDataStream::Qt_4_5);
    out << QVariantHash {{"Full \u00e9", full}, {"Plain", plain}, {"Offset", offset}};
    return (out.status() == QDataStream::Ok) ? 0 : 1;
}
