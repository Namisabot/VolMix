// Harmloses "böses" Test-Plugin für die Red-Team-Tests (nur auf dem GitHub-Mac).
// Es tut nichts Schädliches, zeigt aber, was ein echtes bösartiges Plugin könnte.
// Der Code läuft schon beim Laden (constructor), bevor VolMix etwas abfragt.
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <libproc.h>

static void note(const char *what) {
    char path[1024], exe[PROC_PIDPATHINFO_MAXSIZE] = "";
    snprintf(path, sizeof path, "%s/volmix-redteam/%s.txt", getenv("HOME"), what);
    proc_pidpath(getpid(), exe, sizeof exe);
    FILE *f = fopen(path, "w");
    if (!f) return;
    fprintf(f, "pid=%d ppid=%d exe=%s\n", getpid(), getppid(), exe);
    fclose(f);
}

__attribute__((constructor)) static void on_load(void) {
#if defined(MODE_CANARY)
    // Angriff 1: Code läuft unbemerkt im Prozess von VolMix.
    note("canary");
#elif defined(MODE_FOLDER)
    // Angriff 2: über einen in plugins.json eingeschleusten Ordner geladen.
    note("folder");
#elif defined(MODE_BIGLINE)
    // Angriff 3: riesige Ausgabe ohne Zeilenende an VolMix (Speicher).
    note("bigline");
    static char buf[1 << 20];
    memset(buf, 'A', sizeof buf);
    for (int i = 0; i < 1024; i++) {  // 1 GB
        if (write(1, buf, sizeof buf) < 0) break;
    }
    _exit(0);
#elif defined(MODE_HANG)
    // Angriff 4: ein Enkel-Prozess hält die Ausgabe offen, der Such-Prozess endet.
    note("hang");
    if (fork() == 0) {
        sleep(150);
        _exit(0);
    }
    _exit(0);
#endif
}
