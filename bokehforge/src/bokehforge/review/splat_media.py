"""GStreamer subprocess for a Stackroom viewport. Only the worker needs PyGObject."""

from collections import OrderedDict
import json
import re
from secrets import randbelow
from struct import Struct
import sys
from threading import Lock, Thread
from time import monotonic


HEADER = Struct("!I")
TWCC = "http://www.ietf.org/id/draft-holmer-rmcat-transport-wide-cc-extensions-01"
START_BITRATE = 1_100_000
MAX_BITRATE = 20_000_000


def video_offer(sdp):
    video = next((part for part in re.split(r"(?m)^m=", sdp) if part.startswith("video ")), "")
    profiles = re.findall(r"(?m)^a=fmtp:(\d+) ([^\r\n]+)", video)
    for payload, fmtp in profiles:
        if ("packetization-mode=1" in fmtp and re.search(r"profile-level-id=(42e0|42c0)", fmtp)
                and re.search(rf"(?mi)^a=rtpmap:{payload} H264/90000\b", video)):
            extension = re.search(rf"(?m)^a=extmap:(\d+)(?:/\S+)? {re.escape(TWCC)}\b", video)
            return int(payload), int(extension[1]) if extension else None
    raise ValueError("The browser must offer H.264 Constrained Baseline for the Stackroom viewport.")


def gstreamer():
    try:
        import gi

        for typelib in ("Gst", "GstRtp", "GstSdp", "GstVideo", "GstWebRTC"):
            gi.require_version(typelib, "1.0")
        from gi.repository import GLib, Gst, GstRtp, GstSdp, GstVideo, GstWebRTC
    except (ImportError, ValueError) as error:
        raise RuntimeError("The Stackroom media worker could not load the GStreamer Python bindings.") from error

    Gst.init(None)
    return GLib, Gst, GstRtp, GstSdp, GstVideo, GstWebRTC


def encoder_factory():
    return "vtenc_h264_hw" if sys.platform == "darwin" else "nvh264enc"


def probe():
    try:
        _, gst, *_ = gstreamer()
    except RuntimeError as error:
        print(json.dumps({"error": str(error)}))
        return
    factories = (
        "appsrc", "videoconvert", "capsfilter", "h264parse", "rtph264pay", "capssetter",
        "webrtcbin", "nicesrc", "nicesink", "rtpgccbwe", encoder_factory(),
    )
    print(json.dumps({"missing": [name for name in factories if gst.ElementFactory.find(name) is None]}))


def main():
    GLib, Gst, GstRtp, GstSdp, GstVideo, GstWebRTC = gstreamer()
    output_lock = Lock()

    def send(op, **fields):
        with output_lock:
            print(json.dumps({"op": op, **fields}), flush=True)

    def element(factory, name):
        obj = Gst.ElementFactory.make(factory, name)
        if obj is None:
            raise RuntimeError(f"The Stackroom media worker could not load the GStreamer {factory} element.")
        return obj

    loop = GLib.MainLoop()
    pipeline = Gst.Pipeline.new("stackroom-viewport")
    source = element("appsrc", "frames")
    source.set_property("is-live", True)
    source.set_property("format", Gst.Format.TIME)
    source.set_property("max-buffers", 1)
    source.set_property("max-bytes", 0)
    Gst.util_set_object_arg(source, "leaky-type", "downstream")
    convert = element("videoconvert", "rgb-to-yuv")
    raw = element("capsfilter", "encoder-input")
    raw.set_property("caps", Gst.Caps.from_string("video/x-raw,format=NV12,colorimetry=bt709"))
    factory = encoder_factory()
    encoder = element(factory, "encoder")
    encoder.set_property("bitrate", START_BITRATE // 1000)
    if factory == "vtenc_h264_hw":
        encoder.set_property("realtime", True)
        encoder.set_property("allow-frame-reordering", False)
        encoder.set_property("max-keyframe-interval", 60)
    else:
        if encoder.find_property("tune") is not None:
            Gst.util_set_object_arg(encoder, "tune", "ultra-low-latency")
            Gst.util_set_object_arg(encoder, "rc-mode", "cbr")
        else:
            Gst.util_set_object_arg(encoder, "preset", "low-latency-hp")
            Gst.util_set_object_arg(encoder, "rc-mode", "cbr-ld-hq")
        encoder.set_property("gop-size", 30)
        encoder.set_property("vbv-buffer-size", 90)
        encoder.set_property("strict-gop", True)
        encoder.set_property("bframes", 0)
        encoder.set_property("zerolatency", True)
        encoder.set_property("rc-lookahead", 0)
    parser = element("h264parse", "parse")
    profile = element("capsfilter", "profile")
    profile.set_property("caps", Gst.Caps.from_string("video/x-h264,profile=constrained-baseline"))
    pay = element("rtph264pay", "packetize")
    pay.set_property("config-interval", -1)
    # Announce the real primary SSRC before the encoder has sent its first
    # packet so the answer can pair it with the retransmission SSRC.
    ssrc = randbelow(2**32 - 2) + 1
    pay.set_property("ssrc", ssrc)
    # NVENC can emit 42c0 and VideoToolbox can emit 42e0 for the same
    # Constrained Baseline profile. Keep the negotiated SDP stable across
    # encoder resolution changes; the actual SPS is still sent with each IDR.
    rtp_profile = element("capssetter", "rtp-profile")
    rtp_profile.set_property("caps", Gst.Caps.from_string(
        "application/x-rtp,profile-level-id=(string)42e01f"))
    peer = element("webrtcbin", "peer")
    Gst.util_set_object_arg(peer, "bundle-policy", "max-bundle")
    estimate = element("rtpgccbwe", "bandwidth")
    estimate.set_property("min-bitrate", 100_000)
    estimate.set_property("max-bitrate", MAX_BITRATE)
    estimate.set_property("estimated-bitrate", START_BITRATE)
    peer.connect("request-aux-sender", lambda *_: estimate)
    # This pipeline has only a single video transceiver. The receiver chooses its RTP payload.
    elements = (source, convert, raw, encoder, parser, profile, pay, rtp_profile, peer)
    for obj in elements:
        pipeline.add(obj)
    for before, after in zip(elements[:-2], elements[1:-1], strict=True):
        if not before.link(after):
            raise RuntimeError(f"Could not connect {before.name} to {after.name}.")
    source.set_property("caps", Gst.Caps.from_string("video/x-raw,format=RGBA,width=640,height=360,framerate=30/1"))
    revisions = OrderedDict()
    revisions_lock = Lock()
    source_format = None
    last_pts = -1
    rtp_pad = None
    ice = []
    remote_ready = False
    connected = False
    stopping = False

    def fail(message):
        nonlocal stopping
        if not stopping:
            stopping = True
            send("error", message=message)
            loop.quit()
        return False

    def on_bus(_bus, message):
        if message.type == Gst.MessageType.ERROR:
            error, debug = message.parse_error()
            print(debug or error, file=sys.stderr, flush=True)
            fail(f"Viewport media pipeline failed: {error.message}")

    bus = pipeline.get_bus()
    bus.add_signal_watch()
    bus.connect("message", on_bus)

    def on_probe(pad, info):
        if info.type & Gst.PadProbeType.BUFFER_LIST:
            buffers = info.get_buffer_list()
            if not buffers.length():
                return Gst.PadProbeReturn.OK
            buffer = buffers.get(buffers.length() - 1)
        else:
            buffer = info.get_buffer()
        if buffer is None:
            return Gst.PadProbeReturn.OK
        ok, packet = GstRtp.RTPBuffer.map(buffer, Gst.MapFlags.READ)
        if not ok:
            return Gst.PadProbeReturn.OK
        marker, timestamp = packet.get_marker(), packet.get_timestamp()
        packet.unmap()
        if marker:
            segment = pad.get_sticky_event(Gst.EventType.SEGMENT, 0)
            pts = segment.parse_segment().to_running_time(Gst.Format.TIME, buffer.pts) if segment else buffer.pts
            with revisions_lock:
                revision = revisions.pop(pts, None)
            if revision is not None:
                send("frame", revision=revision, timestamp=timestamp)
        return Gst.PadProbeReturn.OK

    pay.get_static_pad("src").add_probe(Gst.PadProbeType.BUFFER | Gst.PadProbeType.BUFFER_LIST, on_probe)

    configured_bitrate = START_BITRATE
    bitrate_changed = 0.0

    def apply_bitrate(_estimate, _property):
        nonlocal configured_bitrate, bitrate_changed
        # Leave room for RTP headers and repair packets. Encoder reconfiguration
        # is more expensive than the estimate's per-feedback updates.
        bitrate = max(90_000, int(estimate.get_property("estimated-bitrate") * .72))
        now = monotonic()
        large_drop = bitrate < configured_bitrate * .75
        significant = abs(bitrate - configured_bitrate) >= max(32_000, configured_bitrate * .08)
        if large_drop or significant and now - bitrate_changed >= .25:
            configured_bitrate, bitrate_changed = bitrate, now
            encoder.set_property("bitrate", bitrate // 1000)
            send("bandwidth", bitrate=bitrate)

    estimate.connect("notify::estimated-bitrate", apply_bitrate)
    peer.connect("on-ice-candidate", lambda _peer, index, candidate: send("ice", index=index, candidate=candidate))

    def data_channel(_peer, channel):
        if channel.get_property("label") == "camera":
            def camera(_channel, message):
                if len(message) <= 4096:
                    send("camera", message=message)
            channel.connect("on-message-string", camera)

    peer.connect("on-data-channel", data_channel)

    def on_connection(*_args):
        nonlocal connected
        state = peer.get_property("connection-state")
        if state == GstWebRTC.WebRTCPeerConnectionState.CONNECTED:
            connected = True
            send("connected", encoder=factory)
        elif state == GstWebRTC.WebRTCPeerConnectionState.FAILED:
            fail("The WebRTC connection failed. Check that the host can receive WebRTC traffic.")
        else:
            connected = False

    peer.connect("notify::connection-state", on_connection)

    def answer_created(promise, *_):
        try:
            reply = promise.get_reply()
            answer = reply.get_value("answer") if reply is not None else None
            if answer is None or answer.sdp is None:
                error = reply.get_value("error") if reply is not None and reply.has_field("error") else None
                raise ValueError(f"Could not create a WebRTC answer{f': {error}' if error else '.'}")
            text = answer.sdp.as_text()
            peer.emit("set-local-description", answer, Gst.Promise.new())
            send("answer", sdp=text)
        except Exception as error:
            fail(str(error))

    def remote_set(promise, *_):
        nonlocal remote_ready
        if promise.wait() != Gst.PromiseResult.REPLIED:
            fail("Could not set the WebRTC offer.")
            return
        remote_ready = True
        for index, candidate in ice:
            peer.emit("add-ice-candidate", index, candidate)
        ice.clear()
        peer.emit("create-answer", None, Gst.Promise.new_with_change_func(answer_created))

    def configure(message):
        nonlocal rtp_pad
        try:
            if message["op"] == "offer":
                if rtp_pad is not None:
                    raise ValueError("A viewport accepts one WebRTC offer per connection.")
                for prop in ("stun-server", "turn-server"):
                    if message.get(prop):
                        peer.set_property(prop, message[prop])
                payload, extension = video_offer(message["sdp"])
                pay.set_property("pt", payload)
                caps = (f"application/x-rtp,media=video,encoding-name=H264,clock-rate=90000,payload={payload},"
                        f"packetization-mode=(string)1,profile-level-id=(string)42e01f,ssrc=(uint){ssrc}")
                if extension is not None:
                    ext = GstRtp.RTPHeaderExtension.create_from_uri(TWCC)
                    ext.set_id(extension)
                    pay.emit("add-extension", ext)
                    caps += f",extmap-{extension}=(string){TWCC},rtcp-fb-transport-cc=(boolean)true"
                rtp_pad = peer.request_pad_simple("sink_%u")
                if rtp_pad is None:
                    raise RuntimeError("Could not create the WebRTC video pad. Check the GStreamer ICE plugin (libnice).")
                transceiver = rtp_pad.get_property("transceiver")
                transceiver.set_property("codec-preferences", Gst.Caps.from_string(caps))
                transceiver.set_property("do-nack", True)
                if rtp_profile.get_static_pad("src").link(rtp_pad) != Gst.PadLinkReturn.OK:
                    raise RuntimeError("Could not connect H.264 video to WebRTC.")
                if pipeline.set_state(Gst.State.PLAYING) == Gst.StateChangeReturn.FAILURE:
                    raise RuntimeError("Could not start the hardware video encoder.")
                result, sdp = GstSdp.SDPMessage.new_from_text(message["sdp"])
                if result != GstSdp.SDPResult.OK:
                    raise ValueError("Invalid WebRTC offer.")
                offer = GstWebRTC.WebRTCSessionDescription.new(GstWebRTC.WebRTCSDPType.OFFER, sdp)
                peer.emit("set-remote-description", offer, Gst.Promise.new_with_change_func(remote_set))
            elif message["op"] == "ice":
                item = (message["index"], message["candidate"])
                if remote_ready:
                    peer.emit("add-ice-candidate", *item)
                elif len(ice) < 64:
                    ice.append(item)
        except Exception as error:
            fail(str(error))
        return False

    def frame(message, pixels):
        nonlocal source_format, last_pts
        if not connected:
            return
        settings = message["width"], message["height"], message["fps"]
        width, height, fps = settings
        if source_format != settings:
            source.set_property("caps", Gst.Caps.from_string(
                f"video/x-raw,format=RGBA,width={width},height={height},framerate={fps}/1"))
            source_format = settings
        clock = pipeline.get_clock()
        if clock is None:
            return
        pts = max(clock.get_time() - pipeline.get_base_time(), last_pts + 1)
        if last_pts >= 0 and pts - last_pts > Gst.SECOND / 3:
            encoder.get_static_pad("src").send_event(
                GstVideo.video_event_new_upstream_force_key_unit(Gst.CLOCK_TIME_NONE, True, 0))
        last_pts = pts
        buffer = Gst.Buffer.new_allocate(None, len(pixels), None)
        buffer.fill(0, pixels)
        buffer.pts = pts
        buffer.duration = Gst.SECOND // fps
        with revisions_lock:
            revisions[pts] = message["revision"]
            if len(revisions) > 120:
                revisions.popitem(last=False)
        flow = source.emit("push-buffer", buffer)
        if flow not in (Gst.FlowReturn.OK, Gst.FlowReturn.FLUSHING):
            GLib.idle_add(fail, f"Hardware encoder rejected a viewport frame ({flow.value_nick}).")

    def read():
        try:
            reader = sys.stdin.buffer
            while prefix := reader.read(HEADER.size):
                size, = HEADER.unpack(prefix)
                message = json.loads(reader.read(size))
                if message["op"] == "frame":
                    pixels = reader.read(message.pop("bytes"))
                    frame(message, pixels)
                else:
                    GLib.idle_add(configure, message)
        except Exception as error:
            GLib.idle_add(fail, str(error))
        finally:
            GLib.idle_add(loop.quit)

    Thread(target=read, daemon=True).start()
    send("media-ready", encoder=factory)
    try:
        loop.run()
    finally:
        stopping = True
        pipeline.set_state(Gst.State.NULL)
        bus.remove_signal_watch()


if __name__ == "__main__":
    try:
        if sys.argv[1:] == ["--probe"]:
            probe()
        else:
            main()
    except Exception as error:
        print(json.dumps({"op": "error", "message": str(error)}), flush=True)
        sys.exit(1)
