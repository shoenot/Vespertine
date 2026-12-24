#ifndef VESPERTINE_LWIPOPTS_H
#define VESPERTINE_LWIPOPTS_H

/* one thread drives lwIP through the raw API: no OS layer, no locking, no netconn or sockets */
#define NO_SYS                      1
#define SYS_LIGHTWEIGHT_PROT        0
#define LWIP_NETCONN                0
#define LWIP_SOCKET                 0

/* memory: lwIP's own heap and pools, all in .bss */
#define MEM_ALIGNMENT               8
/* PBUF_RAM comes from here, which includes every byte tcp_write copies. the default is 1600 bytes */
#define MEM_SIZE                    (8 * 1024 * 1024)
/* holds at least one full TCP_WND, which out-of-order data can take up. lwIP checks this */
#define PBUF_POOL_SIZE              8192
/* a whole 1514-byte frame in one pbuf */
#define PBUF_POOL_BUFSIZE           1536
#define MEMP_NUM_TCP_PCB            256
#define MEMP_NUM_TCP_PCB_LISTEN     32
#define MEMP_NUM_UDP_PCB            64
#define MEMP_NUM_RAW_PCB            16
/* at least TCP_SND_QUEUELEN, which lwIP derives from TCP_SND_BUF */
#define MEMP_NUM_TCP_SEG            4096

/* protocols */
#define LWIP_IPV4                   1
#define LWIP_IPV6                   1
#define LWIP_RAW                    1
#define LWIP_DHCP                   1
#define LWIP_DNS                    1
#define LWIP_IGMP                   1

#define LWIP_DHCP_DOES_ACD_CHECK    0

/* TCP throughput */
#define TCP_MSS                     1460
#define LWIP_WND_SCALE              1
/* TCP_WND >> TCP_RCV_SCALE has to fit in 16 bits */
#define TCP_RCV_SCALE               3
/* the length of a client's receive ring, connection.rs checks this */
#define TCP_WND                     (256 * 1024)
#define TCP_SND_BUF                 (1024 * 1024)
/* only the sockets API reads this. lwIP requires it to stay below 0xFFFF - 4 * TCP_MSS */
#define TCP_SNDLOWAT                (16 * TCP_MSS)
#define LWIP_TCP_SACK_OUT           1
#define LWIP_TCP_KEEPALIVE          1
#define SO_REUSE                    1

/* netif */
#define LWIP_NETIF_STATUS_CALLBACK  1
#define LWIP_NETIF_LINK_CALLBACK    1

/* Disabled until vnet exports statistics. */
#define LWIP_STATS                  0

#define DNS_TABLE_SIZE              32

#endif
