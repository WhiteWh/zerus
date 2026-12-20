# Phone access over an encrypted overlay network (WhiteWh/zerus)

The Tailscale guide (`docs/fork-mobile-tailscale.md`) gives the phone HTTPS
through `tailscale serve`. An overlay network that already encrypts and
authenticates every host, such as Nebula or WireGuard, needs no HTTPS on top:
the phone and other computers reach the PC's relay over plain HTTP at the PC's
overlay address.

```
phone (Zerus app) --HTTP inside the overlay--> zerus-relay.exe on 192.0.2.10:8787
    zerus-relay.exe on 127.0.0.1:8787 <-- zerus-mobile-connector.exe --> hgs.exe
    another computer's connector --HTTP inside the overlay--> 192.0.2.10:8787
```

## Rules

- Plain HTTP is accepted only for an IP literal of loopback or a private or
  shared address range: 10/8, 172.16/12, 192.168/16, 100.64/10 and IPv6
  fc00::/7. A host name always needs HTTPS: a resolver could point it
  elsewhere. The connector, `hgs mobile`, the desktop's relay fields and the
  Android app apply the same rule.
- Use only addresses of an encrypted network. HTTP itself is not encrypted: a
  relay address on an ordinary LAN would carry the computer credential and the
  legacy connection's content in the clear.
- The Android app permits plain HTTP at the platform level for this; the app
  itself still refuses every other plain HTTP address.

## Setup

1. Settings > Mobile > Connector on this computer: turn on Run a relay on this
   computer and enter the PC's overlay address under Also answer on (IP
   addresses separated by spaces). The relay keeps answering on 127.0.0.1 and
   answers on each address too; an address whose interface is not up yet is
   retried every 30 s. A running relay is started again with the new
   addresses, and at Zerus start a relay started with other addresses is
   restarted.
2. Allow inbound TCP 8787 from the overlay in the overlay's own firewall and in
   Windows Firewall (for the overlay's interface or address range only).
3. Point this PC's connector at `http://OVERLAY-ADDRESS:8787` too (Settings >
   Mobile, Advanced): phone invitations carry the connector's relay address,
   and a connection to the PC's own address never leaves the PC. Another
   computer's connector uses the same address.
4. Pair the phone with the relay at `http://OVERLAY-ADDRESS:8787`.

## Model servers from the phone

A computer whose `hgs --help` carries
`Mobile model servers ABI: model-servers-v1` lets the phone manage its model
servers (`hgs model-server`, `docs/reference.md`, Model servers): Machines,
then a computer's Model servers. The phone shows each server's free memory and
each model's state, speed and needs, and starts (Up) or stops (Down) one model.
Up runs the server's up command detached (`up --detach`) and the phone follows
its outcome (`up-result`); Down asks first, because a server may be shared, and
then runs its down command once (`down --yes`). An unconfirmed start or stop is
never repeated by the phone: the overview read shows the model's real state.
The relay operations are `model_servers`, `model_server_up_result` (reads) and
`model_server_up`, `model_server_down` (mutations), all computer-scoped.
