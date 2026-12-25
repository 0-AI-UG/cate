#ifdef CATE_BROWSER_DIAL_WITNESS
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>
#include <crt_externs.h>

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    char **environment = *_NSGetEnviron();
    size_t count = 0;
    while (environment[count]) count++;
    if (strcmp(argv[1], "--plain-child") == 0) return count == 0 ? 0 : 2;
    const char *port = getenv("CATE_PAGE_DIAL_PORT");
    const char *token = getenv("CATE_PAGE_DIAL_TOKEN");
    bool valid = strcmp(argv[1], "--page-child") == 0 && count == 2 && port && token &&
        strcmp(port, "65535") == 0 &&
        strcmp(token, "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f") == 0;
    return valid ? 0 : 2;
}
#else
#define main browser_broker_main
#include "main.m"
#undef main

static void require(bool ok, const char *message) {
    if (!ok) {
        fprintf(stderr, "%s\n", message);
        exit(EXIT_FAILURE);
    }
}

static void exercise_child(const char *executable, int profile, bool page,
                           PageDialEnvironment *environment) {
    int pipes = open("/dev/null", O_RDWR | O_CLOEXEC);
    require(pipes >= 0, "could not open fixture stdio");
    char *arguments[] = {(char *)executable, page ? "--page-child" : "--plain-child", NULL};
    pid_t child = 0;
    int spawned = launch_child(arguments, profile, pipes, pipes, pipes, pipes, MACH_PORT_NULL,
                               environment->entries, &child);
    erase_dial_token(environment);
    close(pipes);
    require(spawned == 0 && child > 0, "could not spawn environment fixture child");
    int status = 0;
    require(waitpid(child, &status, 0) == child && WIFEXITED(status) && WEXITSTATUS(status) == 0,
            "child received the wrong environment");
}

int main(int argc, char **argv) {
    @autoreleasepool {
        require(argc == 3 && absolute_path(argv[1]) && absolute_path(argv[2]),
                "supply the absolute witness executable and private profile paths");
        int profile = private_profile(argv[2]);
        require(profile >= 0, "fixture profile must be owner-private");
        require(setenv("CATE_DIAL_UNRELATED_FIXTURE", "ignored", 1) == 0,
                "could not add inherited-environment sentinel");
        xpc_object_t request = xpc_dictionary_create(NULL, NULL, 0);
        PageDialEnvironment environment = {0};
        require(dial_environment(request, true, &environment) == EINVAL, "accepted missing dial data");
        require(dial_environment(request, false, &environment) == 0, "refused empty ordinary launch");
        exercise_child(argv[1], profile, false, &environment);

        uint8_t token[CATE_BROWSER_DIAL_TOKEN_BYTES];
        for (size_t i = 0; i < sizeof(token); i++) token[i] = (uint8_t)i;
        xpc_dictionary_set_uint64(request, "dial-port", UINT16_MAX);
        xpc_dictionary_set_data(request, "dial-token", token, sizeof(token) - 1);
        require(dial_environment(request, true, &environment) == EINVAL, "accepted a short dial token");
        xpc_dictionary_set_data(request, "dial-token", token, sizeof(token));
        xpc_dictionary_set_uint64(request, "dial-port", UINT16_MAX + UINT64_C(1));
        require(dial_environment(request, true, &environment) == EINVAL, "accepted an oversized port");
        xpc_dictionary_set_uint64(request, "dial-port", UINT16_MAX);
        require(dial_environment(request, false, &environment) == EINVAL, "ordinary launch accepted dial data");
        require(dial_environment(request, true, &environment) == 0, "refused exact dial endpoint");
        exercise_child(argv[1], profile, true, &environment);
        close(profile);
        puts("Page host inherited exactly its dial port and token; ordinary child inherited an empty environment.");
    }
    return 0;
}
#endif
