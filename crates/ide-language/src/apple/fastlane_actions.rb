# Writes fastlane_actions.txt: every action of the installed fastlane with the names of its options.
# gem install fastlane && ruby fastlane_actions.rb fastlane_actions.txt
require "fastlane"

Fastlane.load_actions
actions = {}
Fastlane::ActionsList.all_actions do |action, name|
  next if action.category == :deprecated
  options = (action.available_options || []).select { |o| o.is_a?(FastlaneCore::ConfigItem) && !o.deprecated }
  actions[name] = options.map { |o| o.key.to_s }
end
Fastlane::Actions.alias_actions.each do |name, others|
  (others || []).each { |other| actions[other] = actions[name] if actions[name] }
end
head = "# fastlane #{Fastlane::VERSION}: each action with the options it takes. Written by fastlane_actions.rb."
lines = actions.sort.map { |name, options| (["#{name}:"] + options).join(" ") }
File.write(ARGV.fetch(0), ([head] + lines).join("\n") + "\n")
