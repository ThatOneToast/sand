"""Read guarded Sand menu actions from a direct vanilla dialog packet."""

import re
import struct

MAX_DIALOG_BYTES = 65536
MAX_VALUES = 4096
MENU_TRIGGER = re.compile(r"/?trigger s[0-9a-f]{15} set [1-9][0-9]{0,9}\Z")
MENU_TEMPLATE = re.compile(r"/?trigger s[0-9a-f]{15} set \$\(choice\)\Z")


def menu_commands(payload):
    """Keep each visible action's index and accept only generated menu triggers."""
    # A zero registry holder ID identifies an inline dialog.
    if not payload.startswith(b"\x00") or len(payload) > MAX_DIALOG_BYTES:
        return []
    offset = 1
    budget = MAX_VALUES

    def take(size):
        nonlocal offset
        if size < 0 or offset + size > len(payload):
            raise ValueError("truncated dialog NBT")
        start = offset
        offset += size
        return payload[start:offset]

    def number(codec):
        return struct.unpack(codec, take(struct.calcsize(codec)))[0]

    def string():
        # The fields and commands we consume are ASCII. Labels can use Java's
        # modified UTF-8 and their decoded text is never used for routing.
        return take(number(">H")).decode("utf-8", errors="replace")

    def value(tag, depth):
        nonlocal budget
        budget -= 1
        if budget < 0 or depth > 24:
            raise ValueError("dialog NBT exceeds fixture limits")
        if tag == 8:
            return string()
        if tag == 9:
            item = take(1)[0]
            count = number(">i")
            if not 0 <= count <= budget:
                raise ValueError("dialog NBT list exceeds fixture limits")
            return [value(item, depth + 1) for _ in range(count)]
        if tag == 10:
            result = {}
            while item := take(1)[0]:
                key = string()
                result[key] = value(item, depth + 1)
            return result
        if tag in (7, 11, 12):
            take(number(">i") * {7: 1, 11: 4, 12: 8}[tag])
            return None
        if 1 <= tag <= 6:
            take((1, 2, 4, 8, 4, 8)[tag - 1])
            return None
        raise ValueError("unknown dialog NBT tag")

    if take(1) != b"\x0a":
        return []
    dialog = value(10, 0)
    if offset != len(payload) or dialog.get("type") not in ("multi_action", "minecraft:multi_action"):
        return []
    actions = dialog.get("actions")
    if not isinstance(actions, list) or len(actions) > 66:
        return []
    inputs = dialog.get("inputs")
    if isinstance(inputs, list) and len(inputs) == len(actions) == 1:
        control, submit = inputs[0], actions[0]
        action = submit.get("action") if isinstance(submit, dict) else None
        template = action.get("template") if isinstance(action, dict) else None
        if (isinstance(control, dict) and control.get("key") == "choice"
                and control.get("type") in ("single_option", "minecraft:single_option")
                and isinstance(template, str) and MENU_TEMPLATE.fullmatch(template)
                and action.get("type") in ("dynamic/run_command", "minecraft:dynamic/run_command")):
            options = control.get("options")
            if isinstance(options, list) and len(options) <= 66:
                tokens = [option.get("id") if isinstance(option, dict) else option for option in options]
                return [guarded_trigger(template.replace("$(choice)", token))
                        if isinstance(token, str) else None for token in tokens]
    commands = []
    for button in actions:
        action = button.get("action") if isinstance(button, dict) else None
        command = action.get("command") if isinstance(action, dict) else None
        if isinstance(command, str) and action.get("type") in ("run_command", "minecraft:run_command"):
            commands.append(guarded_trigger(command))
        else:
            commands.append(None)
    return commands


def guarded_trigger(command):
    if MENU_TRIGGER.fullmatch(command) and int(command.rsplit(" ", 1)[1]) <= 2147483647:
        return command.removeprefix("/")
    return None
