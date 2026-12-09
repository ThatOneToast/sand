"""Opt-in, single-session-loop controls for the vanilla fixture client.

The harness atomically replaces command.json, then waits for status.json's
sent_id before issuing another command. This acknowledges bytes sent, never a
server-accepted action. No thread or control socket can write Minecraft packets.
"""
import json
import math
from pathlib import Path
import struct
import time
import uuid

if __package__:
    from .dialog_input import menu_commands
    from .protocols import profile_for_protocol
else:
    from dialog_input import menu_commands
    from protocols import profile_for_protocol

MAX_COMMAND_BYTES = 4096
MAX_COMMANDS = 32
MAX_DEADLINE_SECONDS = 30


def atomic_json(path, value):
    temporary = path.with_suffix(".tmp")
    temporary.write_text(json.dumps(value, sort_keys=True) + "\n", encoding="utf-8")
    temporary.replace(path)


def packet_varint(data, offset=0):
    """Read a bounded nonnegative wire ID/count, rejecting truncated packets."""
    value = 0
    for shift in range(0, 35, 7):
        if offset >= len(data):
            raise ValueError("truncated entity packet")
        byte = data[offset]
        offset += 1
        value |= (byte & 127) << shift
        if not byte & 128:
            if value > 0x7fffffff:
                raise ValueError("invalid entity ID/count")
            return value, offset
    raise ValueError("oversized entity VarInt")


class ScriptedInput:
    def __init__(self, directory, protocol):
        play = profile_for_protocol(protocol)["packets"]["play"]
        self.received = play["clientbound"]
        self.sent = play["serverbound"]
        self.directory = Path(directory)
        self.ready = False
        self.teleports = 0
        self.entities = {}
        self.menu = []
        self.inventory_state = None
        self.open_container = 0
        self.sent_id = 0
        self.error = None
        self.chunk_batch_started = False
        self.publish()

    def publish(self):
        atomic_json(self.directory / "status.json", {
            "ready": self.ready, "teleports": self.teleports,
            "entities": self.entities, "sent_id": self.sent_id, "error": self.error,
            "menu_choices": [index for index, command in enumerate(self.menu) if command is not None],
            "inventory_ready": self.inventory_state is not None and self.open_container == 0,
        })

    def reset(self):
        self.ready = False
        self.entities.clear()
        self.menu.clear()
        self.inventory_state = None
        self.open_container = 0
        self.chunk_batch_started = False
        self.publish()

    def teleported(self):
        # Called only after the session loop sent teleport/loading replies.
        self.teleports += 1
        self.ready = True
        self.publish()

    def observe(self, packet_id, data):
        if packet_id == self.received["show_dialog"]:
            self.menu = menu_commands(data)
            self.publish()
        elif packet_id == self.received["clear_dialog"]:
            self.menu.clear()
            self.publish()
        elif packet_id == self.received["open_screen"]:
            self.open_container, _ = packet_varint(data)
            self.publish()
        elif packet_id == self.received["container_close"]:
            container, _ = packet_varint(data)
            if container == self.open_container:
                self.open_container = 0
                self.publish()
        elif packet_id in (self.received["container_set_content"], self.received["container_set_slot"]):
            if data.startswith(b"\x00"):
                self.inventory_state, _ = packet_varint(data, 1)
                self.publish()
        elif packet_id == self.received["chunk_batch_start"]:
            if data or self.chunk_batch_started:
                raise ValueError("malformed or nested chunk batch start")
            self.chunk_batch_started = True
        elif packet_id == self.received["chunk_batch_finished"]:
            count, offset = packet_varint(data)
            if not self.chunk_batch_started or offset != len(data) or not 1 <= count <= 1024:
                raise ValueError("malformed or unmatched chunk batch finish")
            self.chunk_batch_started = False
            # ServerboundChunkBatchReceivedPacket: one float. Vanilla's initial
            # desiredChunksPerTick is 9; its accepted finite range is .01..64.
            # The session loop, never this observer, performs the actual write.
            return self.sent["chunk_batch_received"], struct.pack(">f", 9.0)
        elif packet_id == self.received["add_entity"]:
            entity_id, offset = packet_varint(data)
            if len(data) < offset + 16:
                raise ValueError("truncated entity UUID")
            entity_uuid = str(uuid.UUID(bytes=data[offset:offset + 16]))
            # A reused wire ID must not retain a previous UUID binding.
            self.entities = {key: value for key, value in self.entities.items()
                             if value != entity_id and key != entity_uuid}
            if len(self.entities) >= 1024:
                raise ValueError("scripted entity tracking limit exceeded")
            self.entities[entity_uuid] = entity_id
            self.publish()
        elif packet_id == self.received["remove_entities"]:
            count, offset = packet_varint(data)
            if count > 1024:
                raise ValueError("entity removal limit exceeded")
            removed = set()
            for _ in range(count):
                entity_id, offset = packet_varint(data, offset)
                removed.add(entity_id)
            if offset != len(data):
                raise ValueError("trailing entity removal bytes")
            self.entities = {key: value for key, value in self.entities.items()
                             if value not in removed}
            self.publish()

    def poll(self, conn, write_varint, rotation=(0.0, 0.0)):
        """Return the position and rotation of any movement packet sent."""
        path = self.directory / "command.json"
        if not path.exists():
            return
        with path.open("rb") as source:
            raw = source.read(MAX_COMMAND_BYTES + 1)
        if len(raw) > MAX_COMMAND_BYTES:
            raise ValueError("command exceeds byte limit")
        command = json.loads(raw)
        if not isinstance(command, dict):
            raise ValueError("command must be an object")
        sequence = command.get("id")
        if type(sequence) is not int or not 1 <= sequence <= MAX_COMMANDS:
            raise ValueError("invalid command ID/count")
        if sequence == self.sent_id:
            return  # Atomic mailbox still contains the acknowledged command.
        if sequence != self.sent_id + 1:
            raise ValueError("commands must be sequential")
        clock = "expires_unix" if "expires_unix" in command else "deadline"
        deadline = command.get(clock)
        now = time.time() if clock == "expires_unix" else time.monotonic()
        if type(deadline) not in (int, float) or not math.isfinite(deadline) or not now < deadline <= now + MAX_DEADLINE_SECONDS:
            raise ValueError("command deadline expired or exceeds 30 seconds")
        if not self.ready:
            raise ValueError("client is not ready")
        action = command.get("action")
        movement = None
        if action == "attack":
            if set(command) != {"id", clock, "action", "uuid"}:
                raise ValueError("invalid attack fields")
            if not isinstance(command["uuid"], str):
                raise ValueError("target UUID must be a string")
            target = str(uuid.UUID(command["uuid"]))
            if target not in self.entities:
                raise ValueError("target UUID is not currently tracked")
            packet_id, payload = self.sent["attack"], write_varint(self.entities[target])
        elif action == "move_pos_rot":
            if set(command) != {"id", clock, "action", "position"}:
                raise ValueError("invalid movement fields")
            position = command["position"]
            if not isinstance(position, list) or len(position) != 5:
                raise ValueError("position must contain x y z yaw pitch")
            limits = (30000000, 20000000, 30000000, 360, 90)
            if any(type(value) not in (int, float) or not math.isfinite(value) or abs(value) > limit
                   for value, limit in zip(position, limits)):
                raise ValueError("invalid movement coordinates")
            # Harness only supports grounded movement, no horizontal collision.
            packet_id, payload = self.sent["move_player_pos_rot"], struct.pack(">dddffB", *position, 1)
            movement = struct.unpack_from(">dddff", payload)
        elif action == "select_hotbar":
            if set(command) != {"id", clock, "action", "slot"}:
                raise ValueError("invalid hotbar selection fields")
            slot = command["slot"]
            if type(slot) is not int or not 0 <= slot <= 8:
                raise ValueError("hotbar slot must be in 0..8")
            packet_id, payload = self.sent["set_carried_item"], struct.pack(">h", slot)
        elif action == "use_item":
            if set(command) != {"id", clock, "action", "offhand"} or type(command["offhand"]) is not bool:
                raise ValueError("invalid item use fields")
            # Both versions encode hand and sequence as VarInts, then yaw and pitch as floats.
            hand = int(command["offhand"])
            packet_id = self.sent["use_item"]
            payload = write_varint(hand) + write_varint(sequence) + struct.pack(">ff", *rotation)
        elif action == "choose_menu":
            if set(command) != {"id", clock, "action", "index"}:
                raise ValueError("invalid menu selection fields")
            index = command["index"]
            if type(index) is not int or not 0 <= index < len(self.menu) or self.menu[index] is None:
                raise ValueError("menu choice is not available")
            # The unsigned chat command codec carries one UTF-8 string and
            # routes the dialog's vanilla /trigger action as this player.
            text = self.menu[index].encode("ascii")
            packet_id, payload = self.sent["chat_command"], write_varint(len(text)) + text
        elif action == "swap_inventory":
            if set(command) != {"id", clock, "action", "slot", "hotbar"}:
                raise ValueError("invalid inventory swap fields")
            slot, hotbar = command["slot"], command["hotbar"]
            if type(slot) is not int or not 9 <= slot <= 44 or type(hotbar) is not int or not 0 <= hotbar <= 8:
                raise ValueError("inventory swap needs a player slot in 9..44 and a hotbar slot in 0..8")
            if self.inventory_state is None or self.open_container != 0:
                raise ValueError("player inventory is not active")
            # Container ID zero is the player inventory. The SWAP enum is 2.
            # Leave client prediction empty so vanilla owns the item updates.
            packet_id = self.sent["container_click"]
            payload = b"\x00" + write_varint(self.inventory_state) + struct.pack(">hBBBB", slot, hotbar, 2, 0, 0)
        else:
            raise ValueError("unsupported scripted action")
        conn.send_packet(packet_id, payload)
        if action == "choose_menu":
            self.menu.clear()
        self.sent_id = sequence
        self.publish()
        return movement
