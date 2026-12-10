from struct import pack

import pytest

from bokehforge.review.splat_library import GAUSSIAN_PROPERTIES, read_ply_header, write_render_ply
from bokehforge.review.splat_media import video_offer
from bokehforge.review.splat_render import motion_size, parse_pose, viewport_size


@pytest.mark.parametrize("encoding", ["ascii", "binary_big_endian"])
def test_worker_ply_conversion_preserves_gaussian_values_and_comments(tmp_path, encoding):
    fields = sorted(GAUSSIAN_PROPERTIES)
    fields += ["f_rest_0", "f_rest_1", "f_rest_2"]
    values = tuple((index - 3) / 4 for index in range(len(fields)))
    properties = "".join(f"property float {field}\n" for field in fields)
    header = f"ply\nformat {encoding} 1.0\ncomment SplatRenderMode: mip\nelement vertex 1\n{properties}end_header\n"
    original = " ".join(map(str, values)).encode() + b"\n" if encoding == "ascii" else pack(f">{len(fields)}f", *values)
    source = tmp_path / "original.ply"
    converted = tmp_path / "view.ply"
    source.write_bytes(header.encode() + original)
    with source.open("rb") as stream, converted.open("wb") as output:
        write_render_ply(stream, output, read_ply_header(stream))
    data = converted.read_bytes()
    assert data.startswith(b"ply\nformat binary_little_endian 1.0\ncomment SplatRenderMode: mip\n")
    assert data.split(b"end_header\n", 1)[1] == pack(f"<{len(fields)}f", *values)
    assert source.read_bytes() == header.encode() + original


def test_motion_preserves_frame_rate_and_aspect_as_bandwidth_falls():
    full = motion_size(1920, 1080, 8_000_000)
    reduced = motion_size(1920, 1080, 1_000_000)
    low = motion_size(1920, 1080, 250_000)
    assert full == (1280, 720, 30)
    assert full[0] > reduced[0] > low[0]
    assert reduced[2] == 30 and low[2] == 20
    assert abs(reduced[0] / reduced[1] - 16 / 9) < .01
    assert viewport_size(3840, 2160) == (3840, 2160)
    with pytest.raises(ValueError, match="pixel limit"):
        viewport_size(4096, 4096)


def test_camera_pose_retains_exact_still_dimensions_and_rejects_invalid_orientation():
    pose = {"revision": 9, "mesh": True, "size": [979, 717], "fov": 40, "position": [0, 0, 2],
            "quaternion": [0, 0, 0, 1], "clip": [.001, 100]}
    assert parse_pose(pose) == pose
    with pytest.raises(ValueError, match="orientation"):
        parse_pose({**pose, "quaternion": [0, 0, 0, 0]})


def test_signaling_finds_negotiated_h264_and_bandwidth_feedback():
    url = "http://www.ietf.org/id/draft-holmer-rmcat-transport-wide-cc-extensions-01"
    offer = ("v=0\r\nm=video 9 UDP/TLS/RTP/SAVPF 96 108\r\na=rtpmap:96 VP8/90000\r\n"
             "a=rtpmap:108 H264/90000\r\na=fmtp:108 packetization-mode=1;profile-level-id=42e01f\r\n"
             f"a=extmap:4 {url}\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n")
    assert video_offer(offer) == (108, 4)
    with pytest.raises(ValueError, match="Constrained Baseline"):
        video_offer(offer.replace("profile-level-id=42e01f", "profile-level-id=64001f"))
