// Records Qt's short format of dates in every locale, for crates/mr-net/src/time.rs.
// Usage: date-formats <directory of the formats> <directory of the examples>
#include <QtCore>

int main(int argc, char **argv)
{
    QCoreApplication app(argc, argv);
    if (argc != 3)
        return 1;
    QFile formats(QDir(argv[1]).filePath("date-formats.tsv")), examples(QDir(argv[2]).filePath("date-examples.tsv"));
    if (!formats.open(QIODevice::WriteOnly) || !examples.open(QIODevice::WriteOnly))
        return 1;

    // Old names that glibc still has. Qt knows them, but does not list them.
    QSet<QString> names {"no", "no_NO", "iw", "iw_IL", "in", "in_ID", "tl", "tl_PH"};
    for (const QLocale &locale : QLocale::matchingLocales(QLocale::AnyLanguage, QLocale::AnyScript, QLocale::AnyTerritory))
        names << locale.name() << locale.name().section('_', 0, 0);
    QStringList sorted(names.cbegin(), names.cend());
    sorted.sort();

    const QDate date(2026, 3, 5);
    for (const QString &name : std::as_const(sorted))
    {
        const QLocale locale(name);
        const QStringList format {name, locale.dateTimeFormat(QLocale::ShortFormat), locale.amText(), locale.pmText(), locale.zeroDigit()};
        const QStringList example {name, locale.toString(QDateTime(date, QTime(4, 7, 9)), QLocale::ShortFormat)
            , locale.toString(QDateTime(date, QTime(20, 30, 59)), QLocale::ShortFormat)};
        formats.write((format.join('\t') + '\n').toUtf8());
        examples.write((example.join('\t') + '\n').toUtf8());
    }
    return 0;
}
