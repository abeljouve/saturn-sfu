// SPDX-License-Identifier: GPL-2.0-only
'use strict';
'require view';
'require form';

/*
 * The settings of the PON line service, /etc/config/pon. Saving and applying
 * them restarts the service, and with it the session on the line.
 */

return view.extend({
	render: function() {
		let m, s, o;

		m = new form.Map('pon', _('PON line: settings'),
			_('The service that registers the unit on its PON line and brings the WAN up. Applying a change restarts it: the connection goes down and comes back.'));

		s = m.section(form.NamedSection, 'line', 'pon', _('Service'));

		o = s.option(form.Flag, 'enabled', _('Run at boot'));
		o.rmempty = false;

		o = s.option(form.Flag, 'transmit', _('Allow transmission'),
			_('Off: the OAM daemon only listens and nothing is armed. On: the unit registers and transmits in the grants of the OLT. No other equipment may answer on this line with the same identity at the same time.'));
		o.rmempty = false;

		o = s.option(form.Flag, 'led', _('LED of the line'),
			_('On: the LED of the PON cage shows the state of the line, green in service, amber while the unit registers or sees a signal, red when the line is locked. Off: it stays off. The LED of the user port is set in System, LED Configuration.'));
		o.default = '1';
		o.rmempty = false;

		o = s.option(form.Value, 'interface', _('Device of the OAM channel'));
		o.placeholder = 'pon';

		o = s.option(form.DynamicList, 'wan', _('WAN interfaces'),
			_('Interfaces of the network configuration brought up, in this order, once the OLT has opened the user traffic. They need "auto" off there.'));

		o = s.option(form.Value, 'broadcast_vlan', _('VLAN of the broadcast channel'),
			_('Handed to the link, where the WAN listens for the router advertisements of the operator. Empty: none.'));
		o.datatype = 'range(1,4094)';
		o.rmempty = true;

		o = s.option(form.ListValue, 'log_level', _('Log level'));
		o.value('warning', _('Warnings'));
		o.value('info', _('Information'));
		o.value('debug', _('Debug'));
		o.default = 'info';

		o = s.option(form.Flag, 'log_frames', _('Log every OAM frame'),
			_('A hexadecimal dump of each frame received and sent. It fills the log in minutes.'));

		o = s.option(form.Value, 'reg_timeout', _('Registration timeout'), _('Seconds.'));
		o.datatype = 'uinteger';
		o.placeholder = '30';
		o.rmempty = true;

		o = s.option(form.Value, 'traffic_timeout', _('User traffic timeout'), _('Seconds after the registration.'));
		o.datatype = 'uinteger';
		o.placeholder = '60';
		o.rmempty = true;

		o = s.option(form.Value, 'backoff_min', _('Shortest delay before a new session'), _('Seconds.'));
		o.datatype = 'uinteger';
		o.placeholder = '30';
		o.rmempty = true;

		o = s.option(form.Value, 'backoff_max', _('Longest delay before a new session'), _('Seconds.'));
		o.datatype = 'uinteger';
		o.placeholder = '900';
		o.rmempty = true;

		s = m.section(form.NamedSection, 'identity', 'identity', _('Identity'),
			_('What the unit presents to the OLT. The unit registers with this MAC address, the one the line knows; until one is given, the service waits and nothing is transmitted.'));

		o = s.option(form.Value, 'mac', _('MAC address'));
		o.datatype = 'macaddr';
		o.placeholder = '00:00:5E:00:53:01';
		o.rmempty = true;

		o = s.option(form.Value, 'info_oui', _('OUI of the Local Information TLV'));
		o.placeholder = '00-00-5E';

		o = s.option(form.Value, 'info_vendor', _('Vendor word of the Local Information TLV'));
		o.placeholder = '0x00000000';

		s = m.section(form.NamedSection, 'discovery', 'discovery', _('Discovery'));

		o = s.option(form.ListValue, 'mode', _('Mode'));
		o.value('passive', _('Passive'));
		o.value('active', _('Active'));

		o = s.option(form.Value, 'max_pdu', _('Largest OAMPDU'));
		o.datatype = 'range(64,2047)';
		o.placeholder = '1536';

		s = m.section(form.NamedSection, 'information', 'information', _('Information TLVs'));

		o = s.option(form.DynamicList, 'tlv', _('TLVs'), _('One "key=value" entry per TLV.'));

		s = m.section(form.NamedSection, 'operator', 'operator', _('Operator OAM'));

		o = s.option(form.Value, 'oui', _('OUI of the operator'));
		o.rmempty = true;

		o = s.option(form.Value, 'default', _('Answer to an unknown message'));
		o.placeholder = 'none';

		o = s.option(form.DynamicList, 'answer', _('Answers'),
			_('"<message type>=none|echo|response|response:<hex body>"'));

		s = m.section(form.NamedSection, 'attributes', 'attributes', _('Attributes'),
			_('The values the unit answers when the OLT reads them.'));

		o = s.option(form.DynamicList, 'value', _('Values'),
			_('"<branch>/<leaf>=ascii:<text>" or "<branch>/<leaf>=hex:<bytes>"'));

		s = m.section(form.NamedSection, 'policy', 'policy', _('Policy'));

		o = s.option(form.ListValue, 'reset', _('Reset asked by the OLT'));
		o.value('refuse', _('Refuse'));
		o.value('acknowledge', _('Acknowledge only'));
		o.value('honor', _('Restart'));

		o = s.option(form.Value, 'reset_status', _('Status of a refused reset'));
		o.placeholder = '0xA1';

		o = s.option(form.ListValue, 'file_transfer', _('File transfer'));
		o.value('refuse', _('Refuse'));
		o.value('silent', _('Stay silent'));

		o = s.option(form.Value, 'file_transfer_code', _('Code of a refused file transfer'));
		o.datatype = 'uinteger';

		o = s.option(form.ListValue, 'unhandled_set', _('Set of an unknown variable'));
		o.value('acknowledge', _('Acknowledge'));
		o.value('unsupported', _('Answer "unsupported"'));

		o = s.option(form.Flag, 'acknowledge_unapplied', _('Acknowledge what the hardware did not apply'));
		o = s.option(form.Flag, 'accept_unenforced_rules', _('Accept rules the hardware does not enforce'));
		o.default = '1';
		o.rmempty = false;
		o = s.option(form.Flag, 'zero_missing_counters', _('Answer zero for counters the hardware does not have'));
		o.default = '1';
		o.rmempty = false;

		o = s.option(form.ListValue, 'zero_width', _('Meaning of a container width of zero'));
		o.value('128', _('128 bytes'));
		o.value('empty', _('Empty'));

		return m.render();
	}
});
