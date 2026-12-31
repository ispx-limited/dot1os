/* Test-only helper for virt images: creates a virtual wireless interface on a wiphy
 * because OpenWrt mac80211 applies 130-disable_auto_vif.patch. */
#include <errno.h>
#include <linux/nl80211.h>
#include <netlink/genl/ctrl.h>
#include <netlink/genl/genl.h>
#include <netlink/netlink.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(int argc, char **argv) {
    if (argc != 4) {
        fprintf(stderr, "usage: %s <wiphy-idx> <ifname> <managed|ap>\n", argv[0]);
        return 2;
    }
    uint32_t wiphy = (uint32_t)strtoul(argv[1], NULL, 10);
    const char *ifname = argv[2];
    uint32_t iftype;
    if (strcmp(argv[3], "managed") == 0) {
        iftype = NL80211_IFTYPE_STATION;
    } else if (strcmp(argv[3], "ap") == 0) {
        iftype = NL80211_IFTYPE_AP;
    } else {
        fprintf(stderr, "unknown type: %s\n", argv[3]);
        return 2;
    }

    struct nl_sock *sock = nl_socket_alloc();
    if (!sock || genl_connect(sock) < 0) {
        fprintf(stderr, "genl_connect failed\n");
        return 1;
    }
    int family = genl_ctrl_resolve(sock, "nl80211");
    if (family < 0) {
        fprintf(stderr, "nl80211 not found\n");
        nl_socket_free(sock);
        return 1;
    }
    struct nl_msg *msg = nlmsg_alloc();
    if (!msg || !genlmsg_put(msg, 0, 0, family, 0, 0, NL80211_CMD_NEW_INTERFACE, 0)) {
        fprintf(stderr, "nlmsg alloc failed\n");
        if (msg) nlmsg_free(msg);
        nl_socket_free(sock);
        return 1;
    }
    nla_put_u32(msg, NL80211_ATTR_WIPHY, wiphy);
    nla_put_string(msg, NL80211_ATTR_IFNAME, ifname);
    nla_put_u32(msg, NL80211_ATTR_IFTYPE, iftype);

    int err = nl_send_sync(sock, msg);
    nl_socket_free(sock);
    if (err == -NLE_EXIST || err == -EEXIST) {
        return 0;
    }
    if (err < 0) {
        fprintf(stderr, "NL80211_CMD_NEW_INTERFACE failed: %s\n", nl_geterror(err));
        return 1;
    }
    return 0;
}
