'use strict';
// Language and theme. Loaded first, in <head>, so the first paint is already right.
//
// Vietnamese is the source text: code writes L`Đang dùng ${x}` and EN maps
// "Đang dùng {0}" to English. Text in index.html is looked up the same way by
// scanText(). test/i18n.mjs fails when a string has no English entry.

const EN = {
  // navigation
  'Tổng quan': 'Overview', 'Key và model': 'Keys & models', 'Tài khoản': 'Account', 'Nhật ký': 'Logs', 'Mục': 'Sections',
  'Trạng thái ccgw và đường đi của bản Gateway': 'ccgw status and where the Gateway Desktop sends your chats',
  'Trạng thái và đường đi của bản Official': 'Status and route of the Official Desktop',
  'API key của từng nguồn và model thay cho model Claude': 'API keys for each source, and the models that stand in for Claude',
  'Đăng nhập claude.ai của bản Official': 'claude.ai sign-in of the Official Desktop',
  'Chat thử qua ccgw để biết nguồn AI có trả lời không': 'Chat through ccgw to see whether the source answers',
  
  'Bảng điều khiển': 'Control panel', 'Bản Claude Desktop': 'Claude Desktop version',
  'Giao diện': 'Theme', 'Theo hệ thống': 'Match system', 'Sáng': 'Light', 'Tối': 'Dark', 'Ngôn ngữ': 'Language',
  'Làm mới': 'Refresh', 'Mở trang {0}': 'Open {0}',
  'Đang kết nối ccgw…': 'Connecting to ccgw…',

  // status
  'Đang kiểm tra…': 'Checking…', 'Đang chạy': 'Running', 'Đã tắt': 'Stopped', 'Đang mở': 'Open', 'Đã đóng': 'Closed', 'cổng {0}': 'port {0}',
  'ccgw đang chạy': 'ccgw is running', 'ccgw đã tắt': 'ccgw is stopped', 'ccgw đang tắt': 'ccgw is stopped',
  'Bản Official đang mở': 'Official Desktop is open', 'Bản Official đang đóng': 'Official Desktop is closed',
  'Đã đăng nhập claude.ai': 'Signed in to claude.ai', 'Chưa đăng nhập claude.ai': 'Not signed in to claude.ai', 'chưa đăng nhập': 'not signed in',
  'Claude Desktop thường, dùng tài khoản claude.ai': 'The regular Claude Desktop, on your claude.ai account',
  'Claude Desktop ở chế độ gateway sẽ không trả lời được cho tới khi bật lại': 'The Gateway Desktop cannot answer until it is started again',
  'Đăng nhập': 'Sign in', 'Đóng': 'Quit', 'Hiện cửa sổ': 'Show window', 'Mở bản Official': 'Open Official Desktop', 'Mở bản Gateway': 'Open Gateway Desktop',
  'Tắt': 'Stop', 'Khởi động lại': 'Restart', 'Bật ccgw': 'Start ccgw',

  // connection map
  'Sơ đồ kết nối': 'Connection map', 'đang kết nối': 'connected', 'chưa kết nối': 'not connected', 'bị ngắt': 'broken', 'Nguồn AI': 'AI source',
  'gói Pro/Max của bạn → Anthropic': 'your Pro/Max plan → Anthropic', 'gói Claude': 'Claude plan', 'Claude Code bằng gói Claude của bạn': 'Claude Code on your Claude plan',
  'API key → máy chủ Anthropic': 'API key → Anthropic servers', 'máy chủ Anthropic bằng API key của bạn': 'Anthropic with your API key',
  'API key → máy chủ OpenAI': 'API key → OpenAI servers', 'máy chủ OpenAI bằng API key của bạn': 'OpenAI with your API key',
  'API key → máy chủ DeepSeek': 'API key → DeepSeek servers', 'máy chủ DeepSeek bằng API key của bạn': 'DeepSeek with your API key',
  'gói ChatGPT của bạn → OpenAI': 'your ChatGPT plan → OpenAI', 'gói ChatGPT': 'ChatGPT plan', 'Codex CLI bằng gói ChatGPT của bạn': 'Codex CLI on your ChatGPT plan',
  '<b>Codex chưa đăng nhập</b>, nên ccgw không gọi được nguồn này. Mở Terminal, chạy codex login.': '<b>Codex is not signed in</b>, so ccgw cannot reach it. Open Terminal and run codex login.',
  'Codex chưa đăng nhập. Mở Terminal, chạy codex login rồi thử lại.': 'Codex is not signed in. Open Terminal, run codex login, then try again.', 'Chưa cài Codex CLI trên máy này.': 'The Codex CLI is not installed on this computer.',
  'Không cần key, dùng phiên đăng nhập Codex CLI trên máy (gói ChatGPT).': 'No key needed. Uses the Codex CLI sign-in on this computer (ChatGPT plan).', 'Model Codex thay cho model Claude': 'Codex models standing in for Claude',
  '+ Thêm API key': '+ Add API key', 'Đang dùng · {0}': 'In use · {0}', 'Đang dùng': 'In use', 'Đã chọn': 'Selected', 'Đã chọn, chờ khởi động lại': 'Selected, needs a restart', 'Bấm để chuyển': 'Click to switch',
  'đang mở': 'open', 'đã đóng': 'closed', 'đang tắt': 'stopped', 'bản Gateway': 'Gateway', 'bản Official': 'Official',
  'Claude Desktop chạy qua ccgw, bạn chọn nguồn AI': 'Claude Desktop through ccgw, on the AI source you pick', 'Key và model…': 'Keys & models…',
  '<b>Bị ngắt:</b> ccgw đang tắt nên Claude Desktop bản Gateway không trả lời được.': '<b>Broken:</b> ccgw is stopped, so the Gateway Desktop cannot answer.',
  'ccgw đang tắt. Bật lên rồi mở Claude Desktop bản Gateway để chat.': 'ccgw is stopped. Start it, then open the Gateway Desktop to chat.',
  '<b>Thiếu API key</b> cho {0}, nên ccgw không gọi được nguồn này.': '<b>No API key</b> for {0}, so ccgw cannot reach it.', 'Thêm key': 'Add key',
  'Bạn đã chọn <b>{0}</b> nhưng ccgw vẫn đang dùng {1}. Khởi động lại để áp dụng.': 'You picked <b>{0}</b>, but ccgw is still using {1}. Restart to apply.',
  '<b>Claude chưa nhận cài đặt của ccgw</b>, nên chưa chat qua ccgw được.': '<b>Claude does not have the ccgw settings yet</b>, so it cannot chat through ccgw.',
  'ccgw đã sẵn sàng, dùng {0}. Mở Claude Desktop bản Gateway để bắt đầu chat.': 'ccgw is ready, using {0}. Open the Gateway Desktop to start chatting.',
  '<b>Đang kết nối.</b> Tin nhắn trong bản Gateway đi qua ccgw trên máy này, rồi tới {0}.': '<b>Connected.</b> Messages in the Gateway Desktop go through ccgw on this computer, then to {0}.', 'Chat thử': 'Try a chat',
  'đang ở chế độ claude.ai, không đi qua ccgw': 'in claude.ai mode, not going through ccgw', 'thẳng tới claude.ai, bỏ qua ccgw': 'straight to claude.ai, skipping ccgw', 'tài khoản của bạn': 'your account',
  'Desktop chính đang đăng nhập claude.ai nên <b>không dùng ccgw</b>. Muốn chat qua ccgw, chuyển về chế độ Gateway.': 'The main Desktop is signed in to claude.ai, so it <b>does not use ccgw</b>. Switch it to Gateway mode to chat through ccgw.',
  'Chuyển sang Gateway': 'Switch to Gateway', 'Chuyển Claude Desktop sang chế độ gateway (ccgw)? Desktop sẽ đóng rồi mở lại.': 'Switch Claude Desktop to Gateway mode (ccgw)? It will quit and reopen.',
  'Claude Desktop thường, đăng nhập claude.ai': 'The regular Claude Desktop, signed in to claude.ai', 'thẳng tới claude.ai, không qua ccgw': 'straight to claude.ai, not through ccgw',
  '<b>Đang kết nối</b> thẳng tới claude.ai bằng tài khoản của bạn, dùng hạn mức gói claude.ai.': '<b>Connected</b> straight to claude.ai on your account, using your claude.ai plan.',
  '<b>Chưa đăng nhập.</b> Hãy bắt đầu bằng nút này. Nếu đăng nhập thẳng trong cửa sổ Claude lúc bản Gateway đang mở, trình duyệt sẽ trả kết quả về nhầm bản Gateway.': '<b>Not signed in.</b> Start with this button. If you sign in straight in the Claude window while the Gateway Desktop is open, the browser hands the result to the Gateway one.',
  'Bản Official đang đóng. Mở được song song với bản Gateway.': 'The Official Desktop is closed. It can run next to the Gateway one.',

  // the gateway's own Desktop, auto route
  'Claude bản Gateway đang mở': 'Gateway Desktop is open', 'Claude bản Gateway đang đóng': 'Gateway Desktop is closed', 'Claude bản Gateway': 'Gateway Desktop', 'Mở sẽ bật luôn ccgw': 'Opening it starts ccgw too',
  'Chat qua ccgw, đã nhận đúng cài đặt': 'Chats through ccgw, with the right settings', 'Mở sẽ áp dụng luôn cài đặt của ccgw': 'Opening it applies the ccgw settings too', 'Claude Desktop sẽ đóng rồi mở lại ở chế độ Gateway. Tiếp tục?': 'Claude Desktop will quit and reopen in Gateway mode. Continue?',
  'Đóng Claude bản Gateway? Việc đang chạy dở trong đó sẽ dừng. ccgw vẫn chạy.': 'Quit the Gateway Desktop? Anything still running in it stops. ccgw keeps running.', 'Đã đóng bản Gateway': 'Gateway Desktop closed',
  'Tự chuyển nguồn khi lỗi': 'Switch source on failure', 'Khi nguồn chính hết hạn mức, hết tiền, mất đăng nhập hoặc không phản hồi, nguồn kế tiếp trả lời thay. ccgw tự quay lại nguồn chính khi nó chạy lại.': 'When your main source hits its limit, runs out of credit, loses its sign-in or stops responding, the next one answers instead. ccgw goes back to the main source once it works again.',
  'Đã bật tự chuyển nguồn': 'Switching on failure is on', 'Đã tắt tự chuyển nguồn': 'Switching on failure is off', 'Đã lưu thứ tự nguồn': 'Source order saved', 'ccgw đang chạy bản cũ, chưa tự chuyển được. Khởi động lại để dùng.': 'ccgw is running an older version that cannot switch. Restart it to use this.',
  'hết hạn mức': 'limit reached', 'hết tiền': 'out of credit', 'mất đăng nhập hoặc sai key': 'signed out or wrong key', 'không phản hồi': 'not responding', 'không có model này': 'does not have this model', '{0}, thử lại lúc {1}': '{0}, next try at {1}',
  'Chưa có key, bỏ qua': 'No key, skipped', 'Chưa đăng nhập, bỏ qua': 'Not signed in, skipped', 'Đang trả lời': 'Answering', 'Sẵn sàng': 'Ready', 'Không dùng': 'Not used', 'Nguồn chính, đổi trên sơ đồ': 'Main source, change it on the map', 'tính tiền theo token': 'billed per token', 'Ưu tiên hơn': 'Earlier', 'Để sau': 'Later', 'Cho {0} trả lời thay': 'Let {0} stand in',
  'Đang trả lời thay': 'Standing in', '<b>{0} {1}</b>, nên {2} đang trả lời thay. ccgw thử lại {3} lúc {4}.': '<b>{0}: {1}</b>, so {2} is standing in. ccgw tries {3} again at {4}.', '{0} đang trả lời thay {1}.': '{0} is standing in for {1}.', '{0} trả lời thay {1}': '{0} stood in for {1}',
  '{0} lần đổi nguồn': '{0} switched', '{0} lần lỗi, nguồn khác đã trả lời thay': '{0} failed tries answered by another source', 'ccgw đã chuyển yêu cầu này sang {0}.': 'ccgw passed this request on to {0}.', 'Đã đổi': 'Switched',

  // settings of the gateway Desktop
  'Cài đặt Gateway trong Claude': 'Gateway settings in Claude', 'Claude đã dùng đúng cài đặt của ccgw': 'Claude has the right ccgw settings', 'Claude chưa có cài đặt của ccgw': 'Claude does not have the ccgw settings',
  'Cài đặt trong Claude đã cũ': 'The settings in Claude are out of date', 'Không cần làm gì thêm.': 'Nothing left to do.',
  'Bấm nút là xong, không cần mở Settings của Claude.': 'One click does it. No need to open Settings in Claude.', 'Địa chỉ hoặc key của ccgw đã đổi từ lần áp dụng trước.': 'The ccgw address or key changed since they were applied.',
  'Áp dụng vào Claude': 'Apply to Claude', 'Áp dụng lại': 'Apply again', 'Áp dụng': 'Apply',
  'Áp dụng cài đặt vào Claude Desktop? Cửa sổ bản Gateway sẽ đóng rồi mở lại.': 'Apply the settings to Claude Desktop? The Gateway window will quit and reopen.',
  'Đã áp dụng cài đặt vào Claude Desktop': 'Settings applied to Claude Desktop', 'Xem thông số để tự nhập': 'Show the values to enter by hand',

  // overview cards
  'Lấy dữ liệu từ bản Official': 'Bring data from the Official Desktop', 'Cần bấm Allow ở hộp thoại Keychain': 'Click Allow in the Keychain dialog',
  'Đồng bộ từ claude.ai': 'Sync from claude.ai', 'Chép chat, project và skill về bản Gateway để làm tiếp': 'Copy chats, projects and skills to the Gateway Desktop to carry on there',
  'Chép chat, project và skill mới từ bản Official sang bản Gateway?': 'Copy new chats, projects and skills from the Official Desktop to the Gateway one?',
  'Nhận việc từ bản Gateway': 'Take over from the Gateway Desktop', 'Handoff về claude.ai': 'Hand off to claude.ai', 'Gửi ghi chú và phần đã làm thêm ở bản Gateway về project claude.ai': 'Send notes and what was done in the Gateway Desktop to the claude.ai project',
  'Gửi ghi chú bàn giao và phần làm tiếp về project trên claude.ai?': 'Send the handoff notes and the continued work to the claude.ai project?',
  'Hội thoại': 'Conversations', 'Nhà cung cấp': 'Source', 'Cổng': 'Port',
  'Bản Official khác gì bản Gateway?': 'How is Official different from Gateway?', 'Đường đi': 'Route', 'Thẳng tới claude.ai, không qua ccgw. Tắt ccgw vẫn chat được.': 'Straight to claude.ai, not through ccgw. It works with ccgw stopped.',
  'Chi phí': 'Cost', 'Dùng hạn mức gói claude.ai của bạn, không tốn API key.': 'Uses your claude.ai plan, no API key spending.', 'Nơi lưu chat': 'Chats are kept', 'Trên claude.ai. Bản Gateway lưu chat riêng trên máy này.': 'On claude.ai. The Gateway Desktop keeps its own on this computer.',
  'Sao chép': 'Copy', 'Đổi API key': 'Rotate API key', 'Kiểm tra cập nhật': 'Check for updates', 'Kiểm tra bản ccgw mới': 'Check for a new ccgw', 'Đang tải {0}%': 'Downloading {0}%', 'Đang cài, app sẽ tự mở lại': 'Installing, the app will reopen', 'Cập nhật lên {0}': 'Update to {0}',
  'Có bản {0}. Bấm lần nữa để cập nhật.': 'Version {0} is out. Click again to update.', 'Bạn đang dùng bản mới nhất': 'You have the latest version', 'Đã cập nhật CCGW Panel lên {0}': 'CCGW Panel updated to {0}', 'Mở thư mục cấu hình': 'Open config folder', 'Không tìm thấy lệnh ccgw': 'ccgw command not found', 'Không tìm thấy lệnh ccgw trong PATH': 'ccgw command not found in PATH',

  // keys
  'Chỉ lưu trên máy này': 'Stored on this computer only', 'Kiểm tra Anthropic và OpenAI sẽ gửi một tin rất ngắn. Lưu key không đổi nguồn đang dùng.': 'Testing Anthropic or OpenAI sends one very short message. Saving a key does not change the source in use.',
  'Đổi nguồn ở sơ đồ Tổng quan': 'Change the source on the Overview map', 'Kiểm tra': 'Test', 'Không cần key, dùng phiên đăng nhập Claude Code trên máy.': 'No key needed. Uses the Claude Code sign-in on this computer.',
  'Bấm để thay key': 'Click to replace the key', 'Dán key vào đây (sk-ant-…)': 'Paste your key here (sk-ant-…)', 'Dán key vào đây (sk-…)': 'Paste your key here (sk-…)', 'Sao chép key': 'Copy key',
  'Lưu': 'Save', 'Về mặc định': 'Reset to defaults', 'Model OpenAI thay cho model Claude': 'OpenAI models standing in for Claude', 'Model DeepSeek thay cho model Claude': 'DeepSeek models standing in for Claude',
  'Mạnh nhất': 'Most capable', 'Cân bằng': 'Balanced', 'Nhanh, rẻ': 'Fast, cheap', 'Model {0} cho {1}': '{0} model for {1}', 'mặc định': 'default',
  'Đang lấy danh sách model…': 'Loading models…', 'Không lấy được danh sách: {0}.{1}': 'Could not load the list: {0}.{1}', ' Bạn vẫn gõ tên model được.': ' You can still type a model name.', '{0} model trong tài khoản {1} của bạn': '{0} models in your {1} account',
  'Lưu và khởi động lại': 'Save and restart', 'Chưa có key': 'No key', 'Hiện đầy đủ': 'Show in full', 'Thu gọn': 'Shorten',
  'Tìm model…': 'Find a model…', 'Dùng “{0}”': 'Use “{0}”', 'Không có model nào khớp': 'No matching model',
  'Không kết nối được tới máy chủ. Kiểm tra mạng.': 'Could not reach the server. Check your network.', 'Chưa cài Claude Code CLI trên máy này.': 'The Claude Code CLI is not installed on this computer.',
  'Claude Code chưa đăng nhập. Mở Terminal, chạy claude rồi gõ /login.': 'Claude Code is not signed in. Open Terminal, run claude and type /login.', 'Chưa có key.': 'No key yet.',
  'Key đúng nhưng đã hết tiền hoặc vượt hạn mức chi tiêu.': 'The key is valid, but it is out of credit or over its spend limit.', 'Key không đúng hoặc đã bị thu hồi.': 'The key is wrong or was revoked.', 'Key đúng nhưng đang bị giới hạn tốc độ. Thử lại sau ít phút.': 'The key is valid but rate limited. Try again in a few minutes.',
  'Lỗi{0}: {1}': 'Error{0}: {1}', 'Đã đăng nhập': 'Signed in', 'Kết nối được': 'Works', 'key này chưa lưu': 'this key is not saved', '{0} giây': '{0} s',
  'Thêm key cho {0}': 'Add a key for {0}', 'Tạo key ở {0}, mục API keys, rồi dán vào đây. Key chỉ lưu trên máy này.': 'Create a key at {0}, under API keys, and paste it here. It is stored on this computer only.', 'Lưu và dùng': 'Save and use',

  // account
  'Đổi sang tài khoản khác': 'Switch to another account', 'Mở bản Official và đăng xuất ngay trong cửa sổ đó.': 'Open the Official Desktop and sign out in its window.', 'Quay lại trang này rồi bấm': 'Come back here and click',
  'Model, connector và gói cước của bản Official do claude.ai quản lý, chỉnh trong Settings của cửa sổ đó.': 'claude.ai manages the models, connectors and plan of the Official Desktop. Change them in its own Settings.',
  'Bản Gateway sẽ tạm đóng trong lúc bạn đăng nhập, rồi tự mở lại khi xong.': 'The Gateway Desktop closes while you sign in and reopens when you are done.',
  'Đang chờ bạn đăng nhập': 'Waiting for you to sign in', 'Đăng nhập trong cửa sổ Claude vừa mở. Trang này tự cập nhật khi xong.': 'Sign in in the Claude window that just opened. This page updates when you are done.', 'Dừng chờ': 'Stop waiting',
  'Bản Official dùng tài khoản này và giữ đăng nhập kể cả khi đóng.': 'The Official Desktop uses this account and stays signed in when closed.', 'Chưa đăng nhập': 'Not signed in', 'Bản Official cần một tài khoản claude.ai để chat.': 'The Official Desktop needs a claude.ai account to chat.',

  // playground
  'Chat mới': 'New chat', 'Nhắn gì đó để thử…': 'Type something to try…', 'Tin nhắn': 'Message', 'Gửi': 'Send', 'Dừng': 'Stop',
  'Enter để gửi, Shift+Enter xuống dòng': 'Enter to send, Shift+Enter for a new line', 'Đây là tin nhắn thật, tính vào hạn mức hoặc API key của nguồn đang dùng.': 'These are real messages, billed to the plan or API key of the source in use.',
  'Đổi nguồn': 'Change source', '{0} token trong chat này': '{0} tokens in this chat', 'Gửi lại': 'Send again', 'Sao chép câu trả lời': 'Copy reply', 'Đã sao chép': 'Copied',
  'Nguồn này đã hết tiền hoặc vượt hạn mức chi tiêu. Nạp thêm rồi gửi lại, hoặc đổi nguồn.': 'This source is out of credit or over its spend limit. Top it up and send again, or change the source.',
  'API key của nguồn này không đúng hoặc đã bị thu hồi.': 'The API key of this source is wrong or was revoked.',
  'Claude Code hết phiên đăng nhập. Đăng nhập lại rồi gửi lại tin nhắn.': 'The Claude Code sign-in has expired. Sign in again, then resend.',
  'Nguồn này đang chạm giới hạn sử dụng. Đợi một lúc rồi gửi lại, hoặc đổi nguồn.': 'This source has hit its usage limit. Wait a while and send again, or change the source.',
  'Máy chủ của nguồn này đang quá tải. Thử lại sau ít phút.': 'The servers of this source are overloaded. Try again in a few minutes.',
  'Xin chào, bạn là model nào?': 'Hi, which model are you?', 'Viết một câu thơ về Hà Nội': 'Write a line of poetry about Hanoi', '17 × 23 bằng bao nhiêu?': 'What is 17 × 23?',
  'Gửi một câu để thử': 'Send a message to try it', 'Tin nhắn đi đúng đường Claude Desktop bản Gateway đang đi.': 'It takes the same route as the Gateway Desktop.', 'Bật lên để chat thử.': 'Start it to try a chat.',
  'Chưa đọc được danh sách model': 'The model list could not be read', '(không có chữ nào trong câu trả lời)': '(the reply has no text)', 'chữ đầu sau {0}': 'first text after {0}', 'xong sau {0}': 'done in {0}', '{0} token vào, {1} ra': '{0} tokens in, {1} out', 'bị cắt vì quá dài': 'cut off, too long', 'Đã dừng': 'Stopped',

  // usage
  'Thống kê': 'Usage', 'Token và số yêu cầu đã đi qua ccgw': 'Tokens and requests that went through ccgw', 'Token hôm nay': 'Tokens today', 'Khoảng thời gian': 'Time range',
  'Hôm nay': 'Today', 'Hôm qua': 'Yesterday', '7 ngày': '7 days', '30 ngày': '30 days', 'Tất cả': 'All',
  'ccgw đang chạy bản cũ nên chưa đếm token. Khởi động lại để bắt đầu đếm.': 'ccgw is running an older version that does not count tokens. Restart it to start counting.',
  'Tổng token': 'Total tokens', 'Token vào': 'Tokens in', 'Token ra': 'Tokens out', 'Yêu cầu': 'Requests', 'Token theo thời gian': 'Tokens over time', 'Xem dạng bảng': 'Show as a table', 'Theo nguồn': 'By source', 'Theo model': 'By model',
  'Số liệu lấy từ phản hồi của từng nguồn và chỉ lưu trên máy này. ccgw không lưu nội dung chat.': 'The numbers come from each source’s replies and stay on this computer. ccgw does not keep the text of your chats.',
  'Không có yêu cầu nào trong khoảng này': 'No requests in this range', 'Chưa có số liệu': 'No numbers yet', 'Chọn khoảng dài hơn để xem.': 'Pick a longer range.',
  'ccgw đếm token từ phiên bản này trở đi. Gửi một tin nhắn là có số ngay.': 'ccgw counts tokens from this version on. Send a message and the numbers show up.', 'Mở Playground': 'Open Playground',
  '{0}% lấy từ cache': '{0}% from cache', 'không dùng cache': 'no cache used', '{0} mỗi yêu cầu': '{0} per request', '{0} lỗi': '{0} failed', 'không có lỗi': 'none failed', 'từ {0}': 'since {0}',
  'Giờ': 'Time', 'Ngày': 'Date', 'Tổng': 'Total', 'Vào': 'In', 'Ra': 'Out', 'Từ cache': 'From cache', 'Tỉ lệ': 'Share', 'Nguồn': 'Source', 'Không có yêu cầu': 'No requests',
  'Token theo thời gian, dùng phím mũi tên để xem từng cột': 'Tokens over time, use the arrow keys to read each bar',

  // logs
  'Từng yêu cầu đi qua ccgw, cập nhật trực tiếp': 'Every request through ccgw, live', 'Loại nhật ký': 'Kind of log', 'Hệ thống': 'System', 'Lọc theo kết quả': 'Filter by result', 'Chỉ lỗi': 'Failed only', 'Tìm…': 'Search…', 'Tìm trong nhật ký': 'Search the logs',
  'Kết quả': 'Result', 'Thời gian': 'Duration', 'Lỗi {0}': 'Error {0}', 'Đã dừng giữa chừng': 'Stopped before the reply was complete', 'Token vào mới': 'New tokens in', 'Đọc từ cache': 'Read from cache', 'Ghi vào cache': 'Written to cache', 'Tốc độ': 'Speed', '{0} token/giây': '{0} tokens/s',
  'Đang hiện {0} yêu cầu mới nhất trong {1}': 'Showing the latest {0} of {1} requests', 'Không có yêu cầu nào khớp.': 'No matching requests.', 'Chưa có yêu cầu nào được ghi lại.': 'No requests recorded yet.', 'Nguồn AI báo lỗi': 'The AI source reported an error',
  'Tự cuộn': 'Follow', 'Xoá màn hình': 'Clear', 'Mở file': 'Open file', 'Chưa có dòng nào.': 'No lines yet.',

  // dialogs and notices
  'Tiếp tục': 'Continue', 'Huỷ': 'Cancel', 'Chuyển': 'Switch', 'Xong': 'Done', 'Lỗi (mã {0})': 'Failed (code {0})', 'Đã huỷ lệnh': 'Cancelled', 'Đang chạy một lệnh khác, đợi xong đã': 'Another command is running, wait for it to finish',
  'Dùng {0}? ccgw sẽ khởi động lại, {1} hội thoại đang mở có thể bị ngắt giữa chừng.': 'Use {0}? ccgw will restart, which may cut off {1} open conversation(s).', 'Đang dùng {0}': 'Now using {0}',
  'Đang có {0} hội thoại. Tắt ccgw sẽ ngắt chúng.': '{0} conversation(s) are open. Stopping ccgw ends them.',
  'Đã sao chép Base URL': 'Base URL copied', 'Đã sao chép API key': 'API key copied', 'Đã sao chép key': 'Key copied', 'Đã lưu key {0}': '{0} key saved',
  'Tạo API key mới? Key cũ ngừng hoạt động. Panel sẽ khởi động lại gateway và cập nhật profile Claude Desktop (Desktop sẽ mở lại).': 'Create a new API key? The old one stops working. The panel restarts ccgw and updates the Claude Desktop settings (Desktop reopens).', 'Đổi key': 'Rotate', 'Đã đổi API key và cập nhật Claude Desktop': 'API key rotated and Claude Desktop updated',
  'ccgw đang dùng {0}. Khởi động lại để dùng key mới?': 'ccgw is using {0}. Restart to use the new key?', 'Lưu và khởi động lại ccgw? {0} hội thoại đang mở có thể bị ngắt giữa chừng.': 'Save and restart ccgw? This may cut off {0} open conversation(s).', 'Đã áp dụng map model mới': 'New model map applied',
  'Đã bật ccgw': 'ccgw started', 'Đã tắt ccgw': 'ccgw stopped', 'Đã khởi động lại ccgw': 'ccgw restarted', 'Đã mở bản Gateway': 'Gateway Desktop opened', 'Đã mở bản Official': 'Official Desktop opened', 'Đã đóng bản Official': 'Official Desktop closed', 'Đã đổi nguồn': 'Source changed', 'Đã lưu map model': 'Model map saved',

  // connectors (page is off for now)
  'Bỏ hỏi quyền cho mọi connector': 'Skip permission prompts for every connector', 'Đang tải…': 'Loading…', 'Thêm connector': 'Add a connector', 'Đăng nhập qua trình duyệt, Desktop sẽ khởi động lại': 'Sign in in the browser; Desktop restarts', 'tên (vd. mytool)': 'name (e.g. mytool)', 'Thêm URL': 'Add URL',
  'Bản official chỉ nhận connector cục bộ; connector từ xa thêm trong Settings của nó': 'The Official Desktop only takes local connectors; add remote ones in its own Settings', 'Cục bộ': 'Local', 'Từ xa': 'Remote', 'Đang bỏ hỏi quyền cho mọi connector': 'Prompts are skipped for every connector', 'Hỏi trước': 'Ask first', 'Gỡ': 'Remove',
  'Chưa có connector nào.': 'No connectors yet.', 'Đã thêm đủ các preset.': 'Every preset is added.', 'Gỡ connector "{0}"? Claude Desktop sẽ khởi động lại nếu đang mở.': 'Remove connector "{0}"? Claude Desktop restarts if it is open.',
  'Cho "{0}" chạy tool mà không hỏi? Tool có thể gửi email, sửa dữ liệu… mà không cần bạn xác nhận.': 'Let "{0}" run tools without asking? They could send email or change data without your confirmation.', 'Bỏ hỏi': 'Skip prompts',
  'Bỏ hỏi quyền cho mọi connector? Tool sẽ chạy mà không cần xác nhận.': 'Skip prompts for every connector? Tools will run without confirmation.', 'Thêm connector "{0}"? Có thể cần đăng nhập trong trình duyệt; Claude Desktop sẽ khởi động lại.': 'Add connector "{0}"? You may need to sign in in the browser; Claude Desktop restarts.', 'Thêm': 'Add', 'URL phải bắt đầu bằng https://': 'The URL must start with https://',
};

// Messages that come from the Rust side (src-tauri/src), as whole strings.
const EN_BACKEND = {
  'Không kiểm tra được cập nhật: {0}': 'Could not check for updates: {0}', 'Không cài được bản cập nhật: {0}': 'Could not install the update: {0}', 'Chưa có bản cập nhật nào để cài': 'There is no update to install',
  'Nhà cung cấp không hỗ trợ API key': 'This source does not take an API key', 'Key phải bắt đầu bằng {0} và chỉ gồm chữ, số, - và _': 'The key must start with {0} and contain only letters, digits, - and _',
  'Bản ccgw đang cài chưa hỗ trợ kiểm tra kết nối, hãy cập nhật ccgw': 'The installed ccgw cannot test connections yet, please update it', 'Bản ccgw đang cài chưa hỗ trợ map model, hãy cập nhật ccgw': 'The installed ccgw cannot map models yet, please update it',
  'ccgw đang tắt hoặc không trả lời': 'ccgw is stopped or not answering', 'Địa chỉ ccgw không hợp lệ': 'The ccgw address is not valid', 'Không đọc được phản hồi: {0}': 'Could not read the reply: {0}', 'ccgw trả về phản hồi lạ': 'ccgw sent an unexpected reply',
  'Danh sách model không đọc được: {0}': 'The model list could not be read: {0}', 'Mất kết nối với ccgw: {0}': 'Lost the connection to ccgw: {0}', 'Nguồn AI báo lỗi': 'The AI source reported an error', 'Kết nối bị đóng trước khi trả lời xong': 'The connection closed before the reply was complete',
  'Không tìm thấy lệnh ccgw. Cài ccgw trước (xem README của ccgw).': 'ccgw command not found. Install ccgw first (see its README).', 'Lệnh không được phép: ccgw {0}': 'Command not allowed: ccgw {0}', 'Không chạy được ccgw: {0}': 'Could not run ccgw: {0}',
};

const store = {
  get: (k) => { try { return localStorage.getItem(k); } catch { return null; } },
  set: (k, v) => { try { localStorage.setItem(k, v); } catch {} },
};
const prefs = {
  lang: store.get('lang') === 'en' ? 'en' : 'vi',
  theme: ['light', 'dark'].includes(store.get('theme')) ? store.get('theme') : 'system',
};

/** One string, looked up by its Vietnamese text. */
const tr = (s) => (prefs.lang === 'en' ? EN[s] ?? s : s);
/** L`…${x}…`: the same for text with values in it. */
function L(strings, ...values) {
  const key = strings.reduce((out, s, i) => `${out}{${i - 1}}${s}`);
  return tr(key).replace(/\{(\d+)\}/g, (_, i) => values[i]);
}
const backendRules = Object.entries(EN_BACKEND).filter(([k]) => k.includes('{0}'))
  .map(([k, v]) => [new RegExp(`^${k.replace(/[.*+?^$()|[\]\\]/g, '\\$&').replace('{0}', '([^]*)')}$`), v]);
function errText(e) {
  const s = String(e);
  if (prefs.lang !== 'en') return s;
  if (EN_BACKEND[s]) return EN_BACKEND[s];
  for (const [re, v] of backendRules) { const m = s.match(re); if (m) return v.replace('{0}', m[1]); }
  return s;
}

// Text written in HTML: remembered once with its Vietnamese original, then rewritten on every switch.
const scanned = [];
function scanText(root) {
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  for (let n; (n = walker.nextNode());) {
    const vi = n.nodeValue.trim().replace(/\s+/g, ' ');
    if (EN[vi]) { const raw = n.nodeValue, a = raw.match(/^\s*/)[0], b = raw.match(/\s*$/)[0]; scanned.push(() => { n.nodeValue = a + tr(vi) + b; }); }
  }
  for (const el of root.querySelectorAll('[title], [aria-label], [placeholder], [data-confirm]')) {
    for (const name of ['title', 'aria-label', 'placeholder', 'data-confirm']) {
      const vi = el.getAttribute(name);
      if (vi && EN[vi]) scanned.push(() => el.setAttribute(name, tr(vi)));
    }
  }
}

const systemDark = matchMedia('(prefers-color-scheme: dark)');
function applyTheme() {
  const dark = prefs.theme === 'system' ? systemDark.matches : prefs.theme === 'dark';
  document.documentElement.dataset.theme = dark ? 'dark' : 'light';
}
systemDark.addEventListener('change', applyTheme);
applyTheme();
document.documentElement.lang = prefs.lang;
