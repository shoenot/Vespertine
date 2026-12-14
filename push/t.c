#define _GNU_SOURCE
#include <dlfcn.h>
#include <stdio.h>
#include <sys/auxv.h>

int main(void) {
    const char *execfn = (const char *)getauxval(AT_EXECFN);
    printf("AT_EXECFN: %s\n", execfn ? execfn : "(none)");
    Dl_info info;
    if (dladdr((void *)main, &info))
        printf("dladdr:    %s\n", info.dli_fname);
    return 0;
}
