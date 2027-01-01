This package is a dependency of [rqbit](https://github.com/ikatson/rqbit) torrent client.

RustTorrent vendors the Apache-2.0 release 9.1.0. The client opens a connected UDP socket when it
contacts a tracker, uses the same socket for the BEP 15 handshake and announce,
then drops it. Constructing a session creates no UDP socket. HTTP and UDP
announces expose the seed and leecher counts supplied by the tracker. Missing
HTTP fields remain unknown. Magnet discovery announces a positive amount left
while the torrent size is unknown.
