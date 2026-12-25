// Records which plural form Qt chooses in every language of upstream, for crates/mr-linguist/src/plural.rs.
// Usage: plural-forms <directory of the .ts files> <file to write>
#include <QtCore>

int main(int argc, char **argv)
{
    QCoreApplication app(argc, argv);
    if (argc != 3)
        return 1;
    QFile recording(argv[2]);
    if (!recording.open(QIODevice::WriteOnly))
        return 1;

    QStringList languages;
    const QDir directory(argv[1]);
    for (const QString &name : directory.entryList({"*.ts"}, QDir::Files))
    {
        QFile file(directory.filePath(name));
        if (!file.open(QIODevice::ReadOnly))
            return 1;
        languages << QRegularExpression("<TS [^>]*language=\"([^\"]+)\"").match(QString::fromUtf8(file.read(1000))).captured(1);
    }
    languages.sort();

    // Every form is its own number. lrelease drops those that the language does not have.
    const QTemporaryDir temporary;
    const QString source = temporary.filePath("a.ts"), compiled = temporary.filePath("a.qm");
    for (const QString &language : std::as_const(languages))
    {
        QString forms;
        for (int form = 0; form < 9; ++form)
            forms += QString("<numerusform>%1</numerusform>").arg(form);
        QFile file(source);
        if (!file.open(QIODevice::WriteOnly))
            return 1;
        file.write(QString("<!DOCTYPE TS><TS version=\"2.1\" language=\"%1\"><context><name>C</name><message numerus=\"yes\">"
            "<source>n</source><translation>%2</translation></message></context></TS>").arg(language, forms).toUtf8());
        file.close();
        if (QProcess::execute("/usr/lib/qt6/bin/lrelease", {"-silent", source, "-qm", compiled}) != 0)
            return 1;
        QTranslator translator;
        if (!translator.load(compiled))
            return 1;
        QString chosen;
        for (int n = 0; n <= 1200; ++n)
            chosen += translator.translate("C", "n", nullptr, n);
        recording.write((language + '\t' + chosen + '\n').toUtf8());
    }
    return 0;
}
