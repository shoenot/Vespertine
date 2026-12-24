#ifndef VESPERTINE_LWIP_ARCH_CC_H
#define VESPERTINE_LWIP_ARCH_CC_H

/* clang's inttypes.h needs a hosted libc behind it. the printf formats it would give only matter with LWIP_DEBUG */
#define LWIP_NO_INTTYPES_H 1

struct ip_addr;

_Noreturn void vespertine_lwip_assert(const char *message, const char *file, int line);
unsigned int vespertine_lwip_rand(void);
unsigned int vespertine_lwip_tcp_isn(const struct ip_addr *local_addr, unsigned short local_port, 
                                     const struct ip_addr *remote_addr, unsigned short remote_port);

/* diagnostics are printf-style, and only debug builds and runtime sanity warnings use them */
#define LWIP_PLATFORM_DIAG(x) do {} while (0)
#define LWIP_PLATFORM_ASSERT(message) vespertine_lwip_assert((message), __FILE__, __LINE__)
#define LWIP_RAND() ((u32_t)vespertine_lwip_rand())
#define LWIP_HOOK_TCP_ISN vespertine_lwip_tcp_isn

#endif
