$ErrorActionPreference='Stop'
[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false)
$OutputEncoding=[Console]::OutputEncoding
# Match WSL's redirected output to this child shell's UTF-8 pipes.
if ($null -eq $env:WSL_UTF8) { $env:WSL_UTF8 = '1' }
if ($private:KepikIsolated) {
    # MXC starts with a disposable profile. Point PowerShell at the project home.
    $env:USERPROFILE=$env:HOME
    $env:APPDATA=$env:HOME+'\AppData\Roaming'
    $env:LOCALAPPDATA=$env:HOME+'\AppData\Local'
    Set-Variable -Name HOME -Scope Global -Value $env:HOME -Force
    (Get-PSProvider FileSystem).Home=$env:HOME
} else {
    [Console]::InputEncoding=[Console]::OutputEncoding
    $Error.Clear()
}
$global:LASTEXITCODE = 0

$private:program = & {
    $source = $env:KEPIK_EXEC_SOURCE
    $env:KEPIK_EXEC_SOURCE = $null
    if ([string]::IsNullOrWhiteSpace($source)) { throw 'Missing command input' }
    $issues = $null
    $ast = [System.Management.Automation.Language.Parser]::ParseInput($source, [ref]$null, [ref]$issues)
    if ($issues.Count) {
        $issue = $issues[0]
        [Console]::Error.WriteLine("[PowerShell parse, line $($issue.Extent.StartLineNumber), column $($issue.Extent.StartColumnNumber), $($issue.ErrorId)] No statements ran.")
        return
    }
    # Under Stop, Windows PowerShell throws on the first redirected line of
    # native stderr and kills the program, even one that would exit 0. When a
    # script may redirect errors, keep cmdlets strict through their own
    # parameter instead. Any other script keeps the real Stop preference.
    # An imported module has its own session state and always runs as it would
    # in a plain shell, so its functions can still stop on a warning.
    $script:KepikLegacyErrors = $false
    if ($PSVersionTable.PSVersion.Major -le 5) {
        $sources = @($ast)
        $redirects = !!$ast.Find({ $args[0] -is [System.Management.Automation.Language.RedirectionAst] -and $args[0].FromStream -in 'Error','All' }, $true)
        foreach ($command in $ast.FindAll({ $args[0] -is [System.Management.Automation.Language.CommandAst] }, $true)) {
            $name = $command.GetCommandName()
            if (!$name) { $redirects = $redirects -or $command.CommandElements[0] -isnot [System.Management.Automation.Language.ScriptBlockExpressionAst] }
            elseif ($name -in 'iex','Invoke-Expression') { $redirects = $true }
            elseif ($name -match '\.ps1$') {
                $redirects = $true
                $file = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($name)
                if ([IO.File]::Exists($file)) { $sources += [System.Management.Automation.Language.Parser]::ParseFile($file, [ref]$null, [ref]$null) }
            }
        }
        # Respect preference variables and commands that manage them, also in
        # a dot-sourced file. A comment or string that names one has no effect.
        # A plain Stop at the top only repeats the default. Taken literally it
        # would bring back the exception on every redirected warning.
        $strict = @($ast.EndBlock.Statements.Where({ $_ -is [System.Management.Automation.Language.AssignmentStatementAst] -and $_.Extent.Text -match '^\$ErrorActionPreference\s*=\s*([''"]?)Stop\1$' }))
        $manages = {
            param($node)
            if ($node -is [System.Management.Automation.Language.VariableExpressionAst]) {
                return $strict -notcontains $node.Parent -and $node.VariablePath.UserPath -match '^(?:(?:global|local|script|private|variable):\\?)?(?:ErrorActionPreference|PSDefaultParameterValues)$'
            }
            $node -is [System.Management.Automation.Language.CommandAst] -and
                $node.GetCommandName() -match '(?:-(?:Variable|Item)|^(?:set|cl[vi]|[sngcr][vi]))$' -and
                $node.Extent.Text -match 'ErrorActionPreference|PSDefaultParameterValues'
        }
        $script:KepikLegacyErrors = $redirects -and !$sources.Where({ $_.Find($manages, $true) }).Count
    }
    # Instrument statements in the submitted script and directly invoked
    # blocks. Never rewrite a deferred script block (it may be literal data).
    # All insertions use UTF-16 parser offsets, fixed text and integer indices.
    $blocks = $ast.FindAll({
        param($node)
        if ($node -isnot [System.Management.Automation.Language.NamedBlockAst] -and
            $node -isnot [System.Management.Automation.Language.StatementBlockAst]) { return $false }
        for ($scope = $node.Parent; $scope; $scope = $scope.Parent) {
            if ($scope -is [System.Management.Automation.Language.FunctionDefinitionAst]) { return $false }
            if ($scope -is [System.Management.Automation.Language.ScriptBlockExpressionAst] -and
                ($scope.Parent -isnot [System.Management.Automation.Language.CommandAst] -or
                 $scope.Parent.CommandElements[0] -ne $scope -or
                 $scope.Parent.InvocationOperator -notin 'Ampersand','Dot')) { return $false }
        }
        return $true
    }, $true)
    $edits = [System.Collections.Generic.SortedList[int,string]]::new()
    # An error excerpt shows 69 columns. Keep inserted text out of its view.
    $pad = ' ' * 80
    if ($script:KepikLegacyErrors) { foreach ($step in $strict) { $edits[$step.Extent.StartOffset] += '<#'; $edits[$step.Extent.EndOffset] += '#>' } }
    $script:KepikTargets = [System.Collections.Generic.List[object]]::new()
    # A failed optional cmdlet leaves the previous native status intact.
    # Check only on failure, in the executing scope. Never evaluate arguments
    # twice or clear a status the caller can still inspect.
    $script:KepikSteps = [System.Collections.Generic.List[object]]::new()
    $script:KepikInvoked = @{}
    $script:KepikMayHaveExit = {
        param($step)
        foreach ($command in $step.FindAll({ $args[0] -is [System.Management.Automation.Language.CommandAst] }, $true)) {
            $name = $command.GetCommandName()
            $info = $name
            if (!$name) { $info = $script:KepikInvoked[$command.Extent.StartOffset] }
            if ($info -is [string]) { $info = $ExecutionContext.InvokeCommand.GetCommand($info, 'All') }
            if ($info -is [System.Management.Automation.AliasInfo]) { $info = $info.ResolvedCommand }
            # Installed modules can export lookups as functions.
            if ($info -is [System.Management.Automation.FunctionInfo] -and $info.ModuleName) { continue }
            if ($info -isnot [System.Management.Automation.CmdletInfo]) { return $true }
        }
        return $false
    }
    $script:KepikIsNative = {
        param($name)
        $info = $name
        if ($name -is [string]) { $info = $ExecutionContext.InvokeCommand.GetCommand($name, 'All') }
        if ($info -is [System.Management.Automation.AliasInfo]) { $info = $info.ResolvedCommand }
        return $info -is [System.Management.Automation.ApplicationInfo]
    }
    $script:KepikNative = @{}
    $script:KepikRestore = @{}
    $script:KepikFailed = @{}
    $script:KepikPrefixReported = $false
    $script:KepikWatchPrefix = @{}
    $script:KepikCut = $false
    # Limit implicit -Wait to the system executables and literal, bounded
    # forms. Do not follow an unknown stream or expand user arguments here.
    $script:KepikFinite = {
        param($path, $items)
        $system = [Environment]::SystemDirectory
        $literal = [System.Management.Automation.Language.StringConstantExpressionAst]
        if ($path -eq ($system + '\cmd.exe')) {
            # /d disables AutoRun. Only simple built-ins, no interpolation,
            # escaping, extra operands, files, pipes or delegated programs.
            if ($items.Count -ne 4 -or $items[1].Extent.Text -ne '/d' -or
                $items[2].Extent.Text -ne '/c' -or $items[3] -isnot $literal) { return $false }
            foreach ($part in $items[3].Value -split '(?<!>)&') {
                if ($part.Trim(' ') -notmatch '\A(?:echo [A-Za-z0-9._{}: -]+(?:1>&2)?|ver|exit +/b +-?[0-9]+)\z') { return $false }
            }
            return $true
        }
        if ($path -eq ($system + '\bcdedit.exe')) {
            if ($items.Count -lt 2 -or $items.Count -gt 4 -or
                $items[1] -isnot $literal -or $items[1].Value -ne '/enum') { return $false }
            if ($items.Count -ge 3 -and ($items[2] -isnot $literal -or
                $items[2].Value -notmatch '\A(?:[a-z0-9_-]+|\{[a-z0-9-]+\}|/v)\z')) { return $false }
            return $items.Count -lt 4 -or ($items[3] -is $literal -and $items[3].Value -eq '/v')
        }
        if ($path -ne ($system + '\tar.exe') -or $items.Count -lt 3) { return $false }
        $file = 2
        if ($items[1].Extent.Text -cmatch '^(-?[vzjJ]*t[vzjJ]*|--list)$' -and
            $items[2].Extent.Text -ceq '-f') { $file++ }
        elseif ($items[1].Extent.Text -cnotmatch '^-?[vzjJ]*t[vzjJ]*f$') { return $false }
        if ($items.Count -le $file -or $items[$file] -isnot $literal) { return $false }
        # A regular archive in the working directory. Never stdin, a
        # device, a link, a network path or another option.
        $leaf = $items[$file].Value -replace '^\.[\\/]',''
        if ($leaf -notmatch '\A[^-/\\:*?"<>|@][^/\\:*?"<>|]*\.[a-z0-9]+\z' -or
            $leaf -match '^(con|prn|aux|nul|com\d|lpt\d)\.') { return $false }
        for ($j = $file+1; $j -lt $items.Count; $j++) {
            if ($items[$j] -isnot $literal -or $items[$j].Value -match '^[-@]') { return $false }
        }
        if ($PWD.Provider.Name -ne 'FileSystem' -or $PWD.ProviderPath -notmatch '^[a-z]:\\') { return $false }
        try {
            $drive = [IO.DriveInfo]::new($PWD.ProviderPath.Substring(0,3))
            if ($drive.DriveType -notin 'Fixed','Removable','CDRom') { return $false }
            $info = [IO.FileInfo]::new([IO.Path]::Combine($PWD.ProviderPath,$leaf))
            return $info.Exists -and !($info.Attributes -band [IO.FileAttributes]::ReparsePoint)
        } catch { return $false }
    }
    # Resolve at execution time. Aliases and functions can shadow either
    # program. An empty splat adds no parameters to a custom selector.
    $script:KepikListOptions = {
        param($index, $stage)
        $script:KepikWatchPrefix[$index] = $false
        $script:KepikCut = $false
        $script:KepikPrefixCode = $LASTEXITCODE
        $command = $script:KepikSteps[$index]
        $lookup = $ExecutionContext.InvokeCommand
        $producer = $lookup.GetCommand($command.GetCommandName(), 'All')
        $selector = $lookup.GetCommand($command.Parent.PipelineElements[$stage].GetCommandName(), 'All')
        if ($selector -is [System.Management.Automation.AliasInfo]) { $selector = $lookup.GetCommand($selector.Definition, 'All') }
        if ($producer -is [System.Management.Automation.AliasInfo]) { $producer = $producer.ResolvedCommand }
        if ($producer -is [System.Management.Automation.ApplicationInfo] -and
            $selector -is [System.Management.Automation.CmdletInfo] -and
            $selector.ImplementingType.FullName -eq 'Microsoft.PowerShell.Commands.SelectObjectCommand') {
            if ($stage -eq 1 -and (& $script:KepikFinite $producer.Path $command.CommandElements)) { return @{ Wait = $true } }
            $script:KepikWatchPrefix[$index] = $true
        }
        return @{}
    }
    # A short read can cancel the upstream process. Report it only when
    # downstream actually stops receiving, never from a later exit of -1.
    $script:KepikObserve = {
        param($index)
        process {
            $sent = $false
            try { ,$_; $sent = $true }
            finally {
                if (!$sent -and $script:KepikWatchPrefix[$index]) {
                    $script:KepikCut = $true
                    if (!$script:KepikPrefixReported) {
                        [Console]::Error.WriteLine('Select-Object -First stopped receiving native output. $LASTEXITCODE may be stale. Use -Wait for a finite listing.')
                        $script:KepikPrefixReported = $true
                    }
                }
            }
        }
    }
    # Avoid PowerShell's default formatter for native stderr merged into
    # stdout. It includes a source excerpt and an internal wrapper location.
    # A script that sorts records from text needs the original objects.
    $script:KepikText = $source -notmatch 'ErrorRecord'
    $script:KepikStream = {
        param($slot)
        process {
            # Dynamic targets can bind after the consumer was constructed.
            $preference = if ($null -ne $slot) { $script:KepikRestore[$slot] }
            # While a row is handed downstream, consumers must see
            # their original Stop preference, including on early return.
            if ($preference) { $preference.Value = 'Stop' }
            try {
                if ($script:KepikText -and $_ -is [System.Management.Automation.ErrorRecord] -and
                    $_.FullyQualifiedErrorId -in 'NativeCommandError','NativeCommandErrorMessage') {
                    $_.Exception.Message
                } else { ,$_ }
            } finally { if ($preference) { $preference.Value = 'Continue' } }
        }
    }
    $statusVariable = {
        $args[0] -is [System.Management.Automation.Language.VariableExpressionAst] -and
        $args[0].VariablePath.UserPath -in '?','LASTEXITCODE','global:LASTEXITCODE'
    }
    foreach ($block in $blocks) {
        $items = $block.Statements
        for ($i = 0; $i -lt $items.Count; $i++) {
            $step = $items[$i]
            $pipeline = $step
            while ($pipeline -is [System.Management.Automation.Language.AssignmentStatementAst]) { $pipeline = $pipeline.Right }
            # The right side of an assignment may be an expression rather
            # than a pipeline. Parentheses reset $? on Windows PowerShell.
            $first = $pipeline
            $grouped = $false
            while ($first -is [System.Management.Automation.Language.PipelineAst] -or
                   $first -is [System.Management.Automation.Language.CommandExpressionAst]) {
                if ($first -is [System.Management.Automation.Language.PipelineAst]) {
                    $first = $first.PipelineElements[0]
                } else {
                    # Follow simple wrappers such as [string](tool | Out-String).Trim().
                    # Loop until fixpoint so combinations in any order unwrap cleanly.
                    $expression = $first.Expression
                    $varies = { $args[0] -is [System.Management.Automation.Language.ExpressionAst] -and $args[0] -isnot [System.Management.Automation.Language.ConstantExpressionAst] -and $args[0] -isnot [System.Management.Automation.Language.ArrayLiteralAst] }
                    for ($unwrapped = $true; $unwrapped;) {
                        $unwrapped = $false
                        if ($expression -is [System.Management.Automation.Language.MemberExpressionAst] -and
                            $expression.Member -is [System.Management.Automation.Language.StringConstantExpressionAst] -and
                            !($expression -is [System.Management.Automation.Language.InvokeMemberExpressionAst] -and $expression.Arguments.Where({ $_.Find($varies, $true) }).Count)) {
                            $expression = $expression.Expression; $unwrapped = $true
                        } elseif ($expression -is [System.Management.Automation.Language.IndexExpressionAst] -and
                                  $expression.Index -is [System.Management.Automation.Language.ConstantExpressionAst]) {
                            $expression = $expression.Target; $unwrapped = $true
                        } elseif ($expression -is [System.Management.Automation.Language.BinaryExpressionAst] -and
                                  $expression.Operator -in 'Join','Isplit','Csplit','Ireplace','Creplace' -and
                                  !$expression.Right.Find($varies, $true)) {
                            $expression = $expression.Left; $unwrapped = $true
                        } elseif ($expression -is [System.Management.Automation.Language.ConvertExpressionAst]) {
                            $expression = $expression.Child; $unwrapped = $true
                        }
                    }
                    if ($expression -isnot [System.Management.Automation.Language.ParenExpressionAst]) { break }
                    $grouped = $true
                    $first = $expression.Pipeline
                    while ($first -is [System.Management.Automation.Language.AssignmentStatementAst]) { $first = $first.Right }
                }
            }
            if ($first -isnot [System.Management.Automation.Language.CommandAst] -and
                $pipeline -isnot [System.Management.Automation.Language.PipelineAst]) { continue }
            # A handler can immediately follow the enclosing if or & block.
            $next = $items[$i+1]
            for ($owner = $block.Parent; !$next -and $owner -and $owner -ne $ast; $owner = $owner.Parent) {
                # A retry loop tests the status after its last statement.
                if (($owner -is [System.Management.Automation.Language.DoWhileStatementAst] -or
                     $owner -is [System.Management.Automation.Language.DoUntilStatementAst] -or
                     $owner -is [System.Management.Automation.Language.WhileStatementAst]) -and
                    $owner.Condition.Find($statusVariable, $false)) {
                    $next = $owner.Condition
                    break
                }
                if ($owner.Parent -is [System.Management.Automation.Language.NamedBlockAst] -or
                    $owner.Parent -is [System.Management.Automation.Language.StatementBlockAst]) {
                    $siblings = $owner.Parent.Statements
                    $position = [array]::IndexOf($siblings, $owner)
                    if ($position -ge 0) { $next = $siblings[$position+1] }
                }
            }
            # Only the immediate status test belongs to this command.
            # A later $? inside an if body can already refer to another one.
            $test = $next
            while ($test -is [System.Management.Automation.Language.TryStatementAst]) { $test = $test.Body.Statements[0] }
            if ($test -is [System.Management.Automation.Language.IfStatementAst]) { $test = $test.Clauses[0].Item1 }
            elseif ($test -is [System.Management.Automation.Language.ForStatementAst]) { $test = $test.Initializer }
            elseif ($test -is [System.Management.Automation.Language.LabeledStatementAst]) { $test = $test.Condition }
            while ($test -is [System.Management.Automation.Language.AssignmentStatementAst]) { $test = $test.Right }
            if ($test -is [System.Management.Automation.Language.PipelineAst]) { $test = $test.PipelineElements[0] }
            $handlers = @()
            if ($test) {
                $handlers = @($test.FindAll($statusVariable, $false))
            }
            # Unlike $?, the exit code survives into any branch, until another
            # program can replace it. Its own arguments are still evaluated first.
            # Pop-Location and Write-Host cannot replace the exit code.
            $at = $i + 1
            for ($look = $next; $look -and !$handlers.Count; ) {
                $limit = [int]::MaxValue
                foreach ($command in $look.FindAll({ $args[0] -is [System.Management.Automation.Language.CommandAst] }, $false)) {
                    $name = $command.GetCommandName()
                    $info = if ($name) { $ExecutionContext.InvokeCommand.GetCommand($name, 'Cmdlet,Alias') }
                    if ($info -is [System.Management.Automation.AliasInfo]) { $info = $info.ResolvedCommand }
                    if ($info -isnot [System.Management.Automation.CmdletInfo]) { $limit = [Math]::Min($limit, $command.Extent.EndOffset) }
                }
                $handlers = @($look.FindAll({
                    param($node)
                    $node -is [System.Management.Automation.Language.VariableExpressionAst] -and
                    $node.VariablePath.UserPath -in 'LASTEXITCODE','global:LASTEXITCODE' -and
                    $node.Extent.StartOffset -lt $limit
                }, $false))
                $look = if ($look -eq $items[$at] -and $look -is [System.Management.Automation.Language.PipelineAst] -and $look.PipelineElements.Count -eq 1 -and
                    $look.PipelineElements[0] -is [System.Management.Automation.Language.CommandAst] -and $look.PipelineElements[0].GetCommandName() -in 'Pop-Location','popd','Write-Host') { $items[++$at] }
            }
            # Testing the captured output right away is a check as well. The
            # exit code still decides the result if nothing else runs after.
            $look = $next
            while ($look -is [System.Management.Automation.Language.AssignmentStatementAst]) { $look = $look.Right }
            $look = if ($look -is [System.Management.Automation.Language.IfStatementAst]) { $look.Clauses.Item1 } elseif ($look -is [System.Management.Automation.Language.SwitchStatementAst]) { $look.Condition }
            if (!$handlers.Count -and $step -is [System.Management.Automation.Language.AssignmentStatementAst] -and $look) {
                $left = $step.Left
                while ($left -is [System.Management.Automation.Language.AttributedExpressionAst]) { $left = $left.Child }
                if ($left -is [System.Management.Automation.Language.VariableExpressionAst]) {
                    $captured = $left.VariablePath.UserPath -replace '^local:',''
                    $handlers = @($look.FindAll({
                        $args[0] -is [System.Management.Automation.Language.VariableExpressionAst] -and
                        ($args[0].VariablePath.UserPath -replace '^local:','') -eq $captured
                    }, $false))
                }
            }
            $hint = ''
            $watched = $false
            if ($first -is [System.Management.Automation.Language.CommandAst]) {
                $stages = $first.Parent.PipelineElements
                $selector = $stages.Where({ $_ -is [System.Management.Automation.Language.CommandAst] -and $_.CommandElements.ParameterName -contains 'First' }, 'First')[0]
                # -First can stop a native process before its exit code is
                # observed. Drain only the small set of finite producers.
                # Never extend an arbitrary stream or an intervening command.
                if ($selector -and $selector -ne $first -and
                    $selector.GetCommandName() -in 'Select-Object','select','Microsoft.PowerShell.Utility\Select-Object' -and
                    !($selector.CommandElements.ParameterName -match '^Wai(t)?$') -and
                    $selector.CommandElements.Splatted -notcontains $true -and
                    $first.GetCommandName()) {
                    $index = $script:KepikSteps.Count
                    $script:KepikSteps.Add($first)
                    $watched = $true
                    $edits[$step.Extent.StartOffset] += '$script:KepikListParams = & $script:KepikListOptions ' + $index + ' ' + $stages.IndexOf($selector) + '; '
                    $edits[$selector.Extent.StartOffset] += '& $script:KepikObserve ' + $index + ' | '
                    $edits[$selector.CommandElements[0].Extent.EndOffset] += ' @script:KepikListParams'
                }
                # Describe hidden output without replaying it, quoting the
                # command or reading a variable that may hold sensitive data.
                if ($stages[-1].GetCommandName() -eq 'Out-Null') {
                    $hint = ' Out-Null discards pipeline output.'
                } elseif ($step -is [System.Management.Automation.Language.AssignmentStatementAst]) {
                    $hint = ' The assignment captures output. Check `$LASTEXITCODE immediately to handle the failure.'
                } elseif ($first.Redirections.Count) {
                    $hint = ' The command redirects output.'
                }
            }
            # A script block normally resets $? in its caller. Leave a direct
            # status check alone, except on Windows PowerShell where redirected
            # native stderr can throw before the caller gets to check it.
            $checks = @($handlers.Where({ $_.VariablePath.UserPath -eq '?' }))
            if ($checks.Count -and ($PSVersionTable.PSVersion.Major -gt 5 -or
                $test -isnot [System.Management.Automation.Language.CommandBaseAst] -or
                $first -isnot [System.Management.Automation.Language.CommandAst] -or
                ($first.Redirections.FromStream -notcontains 'Error' -and $first.Redirections.FromStream -notcontains 'All'))) { continue }
            $guard = !$handlers.Count -and ($next -or $block.Parent -ne $ast -or $hint)
            $settle = ''
            # A cut can record -1 or leave the previous code in place on
            # modern PowerShell. A real error can still arrive before the cut.
            if ($watched) {
                $staleCode = if ($PSVersionTable.PSVersion.Major -ge 7) {
                    '$LASTEXITCODE -eq -1 -or $LASTEXITCODE -eq $script:KepikPrefixCode'
                } else {
                    '$LASTEXITCODE -eq -1'
                }
                $settle = 'if ($script:KepikCut) { $script:KepikCut = $false; if (' + $staleCode + ') { $global:LASTEXITCODE = 0 } } '
            }
            $failed = '!$?'
            $finish = ''
            # Stop turns even exit-zero native stderr into an exception
            # with 2>&1. Resolve the command at invocation time, scope the
            # preference to it and let the rest of the pipeline drain.
            if ($first -is [System.Management.Automation.Language.CommandAst] -and
                $first.CommandElements.Extent.Text -notcontains '--%' -and
                (($grouped -and $guard) -or $first.Redirections.FromStream -contains 'Error' -or
                 $first.Redirections.FromStream -contains 'All')) {
                $target = $first.CommandElements[0]
                $name = $first.GetCommandName()
                $dynamic = $first.InvocationOperator -eq 'Ampersand' -and
                    ($target -is [System.Management.Automation.Language.VariableExpressionAst] -or
                     $target -is [System.Management.Automation.Language.ExpandableStringExpressionAst])
                $close = ''
                if ($first.Redirections | Where-Object {
                    $_ -is [System.Management.Automation.Language.MergingRedirectionAst] -and
                    $_.FromStream -in 'Error','All'
                }) { $close = ' | & $script:KepikStream' }
                if ($PSVersionTable.PSVersion.Major -ge 7 -and !($grouped -and $guard)) {
                    # Modern PowerShell keeps merged stderr in the pipeline.
                    # Evaluate arguments in the caller's own scope.
                    if ($close) { $edits[$first.Extent.EndOffset] += $close }
                } elseif ($name -or $dynamic) {
                    $index = $script:KepikTargets.Count
                    $script:KepikTargets.Add($name)
                    $native = '$script:KepikNative[' + $index + ']'
                    $restore = '$script:KepikRestore[' + $index + ']'
                    $value = '$script:KepikTargets[' + $index + ']'
                    # Leave the command in its own scope: binding, $input,
                    # $args and side effects belong to its caller. The
                    # target expression stays in its original span, once.
                    $enable = $native + ' = & $script:KepikIsNative ' + $value + '; '
                    if ($PSVersionTable.PSVersion.Major -le 5 -and $first.Redirections.Count) {
                        $enable += 'if (' + $native + ' -and $ErrorActionPreference -eq "Stop") { $ErrorActionPreference="Continue"; ' + $restore + '=$ExecutionContext.SessionState.PSVariable.Get("ErrorActionPreference") }; '
                        if ($stages.Count -gt 1) { $close = ' | & $script:KepikStream' }
                    }
                    $edits[$step.Extent.StartOffset] += $restore + ' = $null; try { '
                    if ($dynamic) {
                        $edits[$target.Extent.StartOffset] += '$(' + $value + ' = '
                        $edits[$target.Extent.EndOffset] += '; ' + $enable + $value + ')'
                    } else { $edits[$step.Extent.StartOffset] += $enable }
                    if ($close) { $edits[$first.Extent.EndOffset] += $close + ' ' + $index }
                    $finish = ' } finally { if (' + $restore + ') { $ErrorActionPreference="Stop" } }'
                    if ($checks.Count -and !$grouped) {
                        # An ignored error sets $? in this scope without
                        # emitting output or adding a record to $Error.
                        # PowerShell controls propagation across blocks.
                        $failure = '$script:KepikFailed[' + $index + ']'
                        $status = '(!$? -and !' + $native + ') -or (' + $native + ' -and $LASTEXITCODE -ne 0)'
                        if ($stages.Count -gt 1) {
                            # PS 5.1 marks a successful native command failed
                            # when it emits stderr. Keep its status separate
                            # from the pipeline so even -EA Ignore in a later
                            # stage still reaches the caller's status check.
                            # A new invocation would rebind automatic variables.
                            # For that case retain the author's real pipeline status.
                            $caller = $first.Find({
                                $args[0] -is [System.Management.Automation.Language.VariableExpressionAst] -and
                                $args[0].VariablePath.UserPath -in 'PSBoundParameters','MyInvocation','input','args','PSItem','_','this'
                            }, $true)
                            if ($caller) { $status = '!$?' }
                            else {
                                $edits[$step.Extent.StartOffset] += $failure + ' = $false; '
                                $edits[$first.Extent.StartOffset] += '. { '
                                $edits[$first.Extent.EndOffset] = '; ' + $failure + ' = ' + $status + ' }' + $edits[$first.Extent.EndOffset]
                                $status = '!$? -or ' + $failure
                            }
                        }
                        $finish = '; ' + $failure + ' = ' + $status + $finish
                        $finish += '; ' + $settle + 'if (' + $failure + ') { Microsoft.PowerShell.Utility\Write-Error -Message "Native command failed" -ErrorAction Ignore }'
                    }
                    $failed = '(!$? -or ' + $native + ')'
                }
            }
            # Retain the actual call target, never a later rebinding of the
            # variable. A parenthesized assignment returns the original value.
            if ($guard -and $first -is [System.Management.Automation.Language.CommandAst] -and
                $first.InvocationOperator -eq 'Ampersand' -and
                $first.CommandElements[0] -is [System.Management.Automation.Language.VariableExpressionAst]) {
                $target = $first.CommandElements[0].Extent
                $edits[$target.StartOffset] += '($script:KepikInvoked[' + $first.Extent.StartOffset + '] = '
                $edits[$target.EndOffset] = ')' + $edits[$target.EndOffset]
            }
            # A table can keep its first set of columns for the whole script,
            # hiding a later projection. Finish common top-level object views
            # before the next statement. Leave captures, nested pipelines,
            # redirects and native byte streams to their original consumers.
            if (!$checks.Count -and $next -and $block.Parent -eq $ast -and
                $step -is [System.Management.Automation.Language.PipelineAst] -and !$step.Background) {
                $tail = $step.PipelineElements[-1]
                if ($tail -is [System.Management.Automation.Language.CommandExpressionAst]) {
                    # Piping a standalone ++ or -- would print a normally silent value.
                    # A void cast has no value that could enter a pipeline.
                    $view = $tail.Expression -isnot [System.Management.Automation.Language.UnaryExpressionAst] -and
                        !($tail.Expression -is [System.Management.Automation.Language.ConvertExpressionAst] -and
                          $tail.Expression.Type.TypeName.FullName -in 'void','System.Void')
                } else {
                    $view = $tail.GetCommandName() -match '^(Microsoft\.PowerShell\.\w+\\)?(Get-\w+|Select-Object|Select-String|Format-\w+|Write-Output|echo|write|select|pwd|gl|ls|dir|gci)$'
                }
                if ($view -and !$tail.Redirections.Count -and !$tail.Extent.Text.Contains('--%')) {
                    $edits[$step.Extent.EndOffset] += $pad + '| Microsoft.PowerShell.Core\Out-Default'
                }
            }
            if ($finish) { $edits[$step.Extent.EndOffset] += $finish }
            if ($settle -and !$guard -and !$checks.Count) { $edits[$step.Extent.EndOffset] += '; ' + $settle }
            if ($guard) {
                $end = $step.Extent.EndOffset
                # After the stop-parsing token, a semicolon still belongs
                # to the native argument. Reuse the physical line break so
                # diagnostics keep the line numbers from the submitted text.
                if ($pipeline -is [System.Management.Automation.Language.PipelineAst] -and
                    $pipeline.PipelineElements[-1].CommandElements.Extent.Text -contains '--%') {
                    if ($end -eq $source.Length) { $edits[$end] += "`n" }
                    if ($source[$end] -eq "`r") { $end++ }
                    if ($source[$end] -eq "`n") { $end++ }
                }
                $index = $script:KepikSteps.Count
                $script:KepikSteps.Add($step)
                # Read $? before anything else can reset it.
                if ($settle) {
                    $edits[$end] += $pad + ';$script:KepikBad = ' + $failed + '; '
                    if ($PSVersionTable.PSVersion.Major -ge 7) {
                        $edits[$end] += 'if ($script:KepikCut -and $LASTEXITCODE -eq $script:KepikPrefixCode) { $script:KepikBad = $false }; '
                    }
                    $edits[$end] += $settle
                    $failed = '$script:KepikBad'
                }
                else { $edits[$end] += $pad + ';' }
                $edits[$end] += 'if (' + $failed + ' -and $LASTEXITCODE -and (& $script:KepikMayHaveExit $script:KepikSteps[' + $index + '])) { [Console]::Error.WriteLine("Stopped after native failure on line ' + $step.Extent.StartLineNumber + ' (exit $LASTEXITCODE).' + $hint + '"); exit $LASTEXITCODE }; ' + $pad
            }
        }
    }
    if (!$edits.Count) { return $ast.GetScriptBlock() }
    $text = [System.Text.StringBuilder]::new($source)
    for ($i = $edits.Count - 1; $i -ge 0; $i--) {
        [void]$text.Insert($edits.Keys[$i], $edits.Values[$i])
    }
    try { [scriptblock]::Create($text.ToString()) }
    catch {
        # The parser can include the expanded command in its exception.
        [Console]::Error.WriteLine('[PowerShell preparation] Cannot preserve this statement form. No statements ran.')
        return
    }
}
if ($null -eq $private:program) { exit 1 }
try {
    if ($private:KepikIsolated) {
        # Create one level at a time, inside MXC, only after successful parsing.
        # Do not initialize a child of a junction, even in a writable location.
        foreach ($directory in @($env:ProgramData, $env:HOME, ($env:HOME+'\AppData'), $env:APPDATA, $env:LOCALAPPDATA)) {
            $info = [IO.Directory]::CreateDirectory($directory)
            if ($info.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'A tool profile directory is a reparse point' }
        }
    }
    if ($script:KepikLegacyErrors) {
        # A function called with its own -ErrorAction changes the preference
        # in its scope. Everything it calls must follow that choice.
        $PSDefaultParameterValues['*:ErrorAction'] = {
            # The author's own variable is a different object, even with the
            # same value and in a file this runner has never parsed.
            $chosen = $ExecutionContext.SessionState.PSVariable.Get('ErrorActionPreference')
            if ($null -ne $chosen.Value -and ($chosen.Value -ne 'Continue' -or $chosen -ne $global:KepikPreference)) { return $chosen.Value }
            $caller = $ExecutionContext.SessionState.PSVariable.GetValue('PSCmdlet')
            if ($caller -is [System.Management.Automation.PSCmdlet]) {
                $calls = (Microsoft.PowerShell.Utility\Get-PSCallStack -ErrorAction Stop).InvocationInfo
                # An advanced function is bound before it appears on the
                # stack. Adding Stop to the function would also kill the
                # native programs it starts, directly or through another
                # function. Apply it only to commands in the body.
                if ($calls -notcontains $caller.MyInvocation) { return }
            }
            'Stop'
        }
        $ErrorActionPreference = 'Continue'
        $global:KepikPreference = $ExecutionContext.SessionState.PSVariable.Get('ErrorActionPreference')
    }
    # Complete formatting here. The host's implicit formatter may still be
    # buffering the first table when the explicit native exit below runs.
    & $private:program | Microsoft.PowerShell.Core\Out-Default
} catch {
    # Never format the full ErrorRecord or its source excerpt. The exception
    # message is ordinary untrusted stderr and goes through the normal redactor.
    $code = ($_.FullyQualifiedErrorId -split ',', 2)[0]
    if ($code -notmatch '^[A-Za-z][A-Za-z0-9_.]{0,79}$') { $code = $_.Exception.GetType().Name }
    $detail = ($_.Exception.Message -split '[\r\n]', 2)[0]
    $detail = $detail.Substring(0, [Math]::Min(1024, $detail.Length))
    $n = $_.InvocationInfo.ScriptLineNumber
    $lines = $private:program.ToString() -split '\r\n?|\n'
    $location = 'location unavailable'
    if ($n -gt 0 -and $n -le $lines.Length -and $_.InvocationInfo.Line -and
        $_.InvocationInfo.Line.TrimEnd() -ceq $lines[$n-1].TrimEnd()) { $location = "line $n" }
    if ($_.Exception -is [System.Management.Automation.PSSecurityException]) {
        [Console]::Error.WriteLine('PowerShell security check failed. Keep the current policy and permissions. No retry, even in a child process. Report the blocked check.')
    }
    [Console]::Error.WriteLine("[PowerShell runtime, $location, $($_.CategoryInfo.Category), $code] $detail")
    exit 1
}
if ($null -ne $LASTEXITCODE) { exit $LASTEXITCODE }
