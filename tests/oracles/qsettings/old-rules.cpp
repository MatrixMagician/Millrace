// Writes RSS rules the way qBittorrent did before 4.1, as a fixture for the scenario rss-old-rules.
// Usage: old-rules <new file>
#include <QtCore>

int main(int argc, char **argv)
{
    if (argc != 2)
        qFatal("usage: old-rules <new file>");
    const QString path = QString::fromLocal8Bit(argv[1]);
    if (QFile::exists(path))
        qFatal("%s exists", qUtf8Printable(path));

    const QDate day {2017, 5, 6};
    const QTime time {7, 8, 9};
    const QVariantHash full {{"name", "Full"}, {"must_contain", "one|two"}, {"must_not_contain", "three"},
        {"save_path", "/rules/full"}, {"affected_feeds", QStringList {"http://a.example/1.xml", "http://b.example/2.xml"}},
        {"enabled", true}, {"category_assigned", "old"}, {"use_regex", true}, {"add_paused", 1},
        {"episode_filter", "1x2;"}, {"last_match", QDateTime(day, time)}, {"ignore_days", 3}};
    const QVariantHash plain {{"name", "Plain"}, {"must_contain", ""}, {"must_not_contain", ""}, {"save_path", ""},
        {"affected_feeds", QStringList {}}, {"enabled", false}, {"category_assigned", ""}, {"use_regex", false},
        {"add_paused", 0}, {"episode_filter", ""}, {"last_match", QDateTime {}}, {"ignore_days", 0}};
    const QVariantHash utc {{"name", "UTC"}, {"enabled", true}, {"add_paused", 2},
        {"last_match", QDateTime(day, time, QTimeZone::UTC)}};
    const QVariantHash texts {{"name", "Texts"}, {"enabled", "true"}, {"use_regex", "false"}, {"add_paused", "1"},
        {"ignore_days", "4"}, {"affected_feeds", "http://a.example/1.xml"}, {"last_match", "2017-05-06T07:08:09Z"},
        {"must_contain", 5}, {"save_path", QString()}};
    const QVariantHash bare {{"name", "Bare"}};
    const QVariantHash nameless {{"must_contain", "lost"}};

    QSettings settings {path, QSettings::IniFormat};
    settings.setValue("download_rules", QVariantHash {{"Full", full}, {"Plain", plain}, {"another key", utc},
        {"Texts", texts}, {"Bare", bare}, {"Nameless", nameless}});
    settings.sync();
    return (settings.status() == QSettings::NoError) ? 0 : 1;
}
