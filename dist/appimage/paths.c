// Tells the libraries in the AppImage where their files are. It is linked into the program, so its functions are
// found before those of glibc. The usual way is a script that sets variables, but the programs that we start would
// get them too, and a file manager that loads our modules does not work.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <limits.h>
#include <stdio.h>
#include <string.h>
#include <sys/auxv.h>
#include <unistd.h>

#define VISIBLE __attribute__((visibility("default")))

extern char **environ;

// The folder `usr` of the AppImage. Empty until `find_files` has run.
static char root[PATH_MAX];
static char data_dirs[2 * PATH_MAX];
static char modules[PATH_MAX + 32];
static char loaders[PATH_MAX + 32];
static char locales[PATH_MAX + 32];
static const char *certificates;

static char *in_environment(const char *name)
{
    const size_t length = strlen(name);
    for (char **entry = environ; entry && *entry; ++entry)
    {
        if ((strncmp(*entry, name, length) == 0) && ((*entry)[length] == '='))
            return *entry + length + 1;
    }
    return NULL;
}

static __attribute__((constructor)) void find_files(void)
{
    char path[PATH_MAX];
    const ssize_t length = readlink("/proc/self/exe", path, sizeof(path) - 1);
    if (length <= 0)
        return;
    path[length] = '\0';
    // From `usr/bin/millrace` to `usr`.
    for (int i = 0; i < 2; ++i)
    {
        char *slash = strrchr(path, '/');
        if (!slash)
            return;
        *slash = '\0';
    }

    const char *others = in_environment("XDG_DATA_DIRS");
    if (!others || !*others)
        others = "/usr/local/share:/usr/share";
    // Without our folder rather than with half of a list.
    if (snprintf(data_dirs, sizeof(data_dirs), "%s/share:%s", path, others) >= (int)sizeof(data_dirs))
        data_dirs[0] = '\0';
    snprintf(modules, sizeof(modules), "%s/lib/gio/modules", path);
    snprintf(loaders, sizeof(loaders), "%s/lib/loaders.cache", path);
    snprintf(locales, sizeof(locales), "%s/share/locale", path);

    // Our OpenSSL looks only where AlmaLinux has them.
    static const char *const bundles[] = {
        "/etc/ssl/certs/ca-certificates.crt",                // Debian, Ubuntu, Arch
        "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem", // Fedora
        "/etc/ssl/ca-bundle.pem",                            // openSUSE
        "/etc/ssl/cert.pem",
    };
    for (size_t i = 0; !certificates && (i < sizeof(bundles) / sizeof(*bundles)); ++i)
    {
        if (access(bundles[i], R_OK) == 0)
            certificates = bundles[i];
    }
    strcpy(root, path);
}

static char *lookup(const char *name)
{
    char *value = in_environment(name);
    if (!root[0])
        return value;
    if (strcmp(name, "XDG_DATA_DIRS") == 0)
        return data_dirs[0] ? data_dirs : value;
    // The modules of the system are made for another GTK or GLib, so ours replace them.
    if ((strcmp(name, "GTK_EXE_PREFIX") == 0))
        return root;
    if (strcmp(name, "GIO_MODULE_DIR") == 0)
        return modules;
    if (strcmp(name, "GDK_PIXBUF_MODULE_FILE") == 0)
        return loaders;
    if ((strcmp(name, "GTK_PATH") == 0) || (strcmp(name, "GIO_EXTRA_MODULES") == 0))
        return NULL;
    if (!value && certificates && !in_environment("SSL_CERT_DIR") && (strcmp(name, "SSL_CERT_FILE") == 0))
        return (char *)certificates;
    return value;
}

VISIBLE char *getenv(const char *name)
{
    return lookup(name);
}

// OpenSSL asks with this one.
VISIBLE char *secure_getenv(const char *name)
{
    return getauxval(AT_SECURE) ? NULL : lookup(name);
}

// GTK and GLib have the folder of their translations built in.
VISIBLE char *bindtextdomain(const char *domain, const char *folder)
{
    char *(*next)(const char *, const char *) = (char *(*)(const char *, const char *))dlsym(RTLD_NEXT, "bindtextdomain");
    if (!next)
        return NULL;
    const int is_system = folder && (strcmp(folder, "/usr/share/locale") == 0);
    return next(domain, (is_system && root[0]) ? locales : folder);
}
