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
    $global:LASTEXITCODE = 0
}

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
    $script:KepikTargets = [System.Collections.Generic.List[string]]::new()
    $script:KepikNative = @{}
    # Resolve at execution time. A script may have defined functions or
    # aliases shadowing either command. An empty splat adds no parameters.
    $script:KepikListOptions = {
        param($index)
        $lookup = $ExecutionContext.InvokeCommand
        $producer = $lookup.GetCommand($script:KepikTargets[$index], 'All')
        $selector = $lookup.GetCommand($script:KepikTargets[$index+1], 'All')
        if ($selector -is [System.Management.Automation.AliasInfo]) { $selector = $selector.ResolvedCommand }
        if ($producer -is [System.Management.Automation.ApplicationInfo] -and
            $selector -is [System.Management.Automation.CmdletInfo] -and
            $selector.ImplementingType.FullName -eq 'Microsoft.PowerShell.Commands.SelectObjectCommand') {
            return @{ Wait = $true }
        }
        return @{}
    }
    # Avoid PowerShell's default formatter for native stderr merged into
    # stdout. It includes a source excerpt and an internal wrapper location.
    $script:KepikStream = { process {
        if ($_ -is [System.Management.Automation.ErrorRecord] -and
            $_.FullyQualifiedErrorId -in 'NativeCommandError','NativeCommandErrorMessage') {
            $_.Exception.Message
        } else { $_ }
    } }
    foreach ($block in $blocks) {
        $items = $block.Statements
        for ($i = 0; $i -lt $items.Count; $i++) {
            $step = $items[$i]
            $pipeline = $step
            if ($step -is [System.Management.Automation.Language.AssignmentStatementAst]) { $pipeline = $step.Right }
            # The right side of an assignment may be an expression rather
            # than a pipeline. Parentheses reset $? on Windows PowerShell.
            $first = $pipeline
            $grouped = $false
            while ($first -is [System.Management.Automation.Language.PipelineAst] -or
                   $first -is [System.Management.Automation.Language.CommandExpressionAst]) {
                if ($first -is [System.Management.Automation.Language.PipelineAst]) {
                    $first = $first.PipelineElements[0]
                } elseif ($first.Expression -is [System.Management.Automation.Language.ParenExpressionAst]) {
                    $grouped = $true
                    $first = $first.Expression.Pipeline
                } else { break }
            }
            if ($first -isnot [System.Management.Automation.Language.CommandAst] -and
                $pipeline -isnot [System.Management.Automation.Language.PipelineAst]) { continue }
            # A handler can immediately follow the enclosing if or & block.
            $next = $items[$i+1]
            for ($owner = $block.Parent; !$next -and $owner -and $owner -ne $ast; $owner = $owner.Parent) {
                if ($owner.Parent -is [System.Management.Automation.Language.NamedBlockAst] -or
                    $owner.Parent -is [System.Management.Automation.Language.StatementBlockAst]) {
                    $siblings = $owner.Parent.Statements
                    $position = [array]::IndexOf($siblings, $owner)
                    if ($position -ge 0) { $next = $siblings[$position+1] }
                }
            }
            $handler = $null
            if ($next) {
                $handler = $next.Find({
                    param($node)
                    $node -is [System.Management.Automation.Language.VariableExpressionAst] -and
                    $node.VariablePath.UserPath -in '?','LASTEXITCODE','global:LASTEXITCODE'
                }, $false)
            }
            $hint = ''
            if ($first -is [System.Management.Automation.Language.CommandAst]) {
                $stages = $first.Parent.PipelineElements
                $selector = $stages[1]
                # -First stops the upstream process early. For a finite tar
                # listing, drain it once so even a late archive error survives.
                # Never extend an arbitrary stream or an intervening command.
                if ($selector -is [System.Management.Automation.Language.CommandAst] -and
                    $selector.GetCommandName() -in 'Select-Object','select','Microsoft.PowerShell.Utility\Select-Object' -and
                    $selector.CommandElements.ParameterName -contains 'First' -and
                    !($selector.CommandElements.ParameterName -match '^Wai(t)?$') -and
                    $selector.CommandElements.Splatted -notcontains $true -and
                    $first.GetCommandName() -match '(^|[\\/])(bsd)?tar(\.exe)?$' -and
                    $first.CommandElements[1].Extent.Text -cmatch '^(-?[vzjJ]*t[vzjJ]*f?|--list)$') {
                    $index = $script:KepikTargets.Count
                    $script:KepikTargets.Add($first.GetCommandName())
                    $script:KepikTargets.Add($selector.GetCommandName())
                    $edits[$step.Extent.StartOffset] = '$script:KepikListParams = & $script:KepikListOptions ' + $index + '; '
                    $edits[$selector.CommandElements[0].Extent.EndOffset] = ' @script:KepikListParams'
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
            # A wrapper would change the automatic $? observed by the caller.
            if ($handler -and $handler.VariablePath.UserPath -eq '?') { continue }
            $guard = !$handler -and ($next -or $block.Parent -ne $ast -or $hint)
            $failed = '!$?'
            # Stop turns even exit-zero native stderr into an exception
            # with 2>&1. Resolve the command at invocation time, scope the
            # preference to it and let the rest of the pipeline drain.
            if ($first -is [System.Management.Automation.Language.CommandAst] -and
                (($grouped -and $guard) -or $first.Redirections.FromStream -contains 'Error' -or
                 $first.Redirections.FromStream -contains 'All')) {
                $target = $first.CommandElements[0]
                $name = $first.GetCommandName()
                $dynamic = $first.InvocationOperator -eq 'Ampersand' -and
                    ($target -is [System.Management.Automation.Language.VariableExpressionAst] -or
                     $target -is [System.Management.Automation.Language.ExpandableStringExpressionAst])
                if ($name -or $dynamic) {
                    $index = $script:KepikTargets.Count
                    $script:KepikTargets.Add($name)
                    $native = '$script:KepikNative[' + $index + ']'
                    $resolve = $native + ' = $KepikTarget -is [string] -and $ExecutionContext.InvokeCommand.GetCommand($KepikTarget, "All") -is [System.Management.Automation.ApplicationInfo]; '
                    $resolve += 'if (' + $native + ' -and $ErrorActionPreference -eq "Stop") { $ErrorActionPreference="Continue" }; '
                    if ($dynamic) {
                        # Evaluate the target expression once. It stays in
                        # its original source span, never copied as code.
                        $edits[$first.Extent.StartOffset+1] = ' { $KepikTarget = '
                        $edits[$target.Extent.EndOffset] = '; ' + $resolve + '& $KepikTarget'
                    } else {
                        $edits[$first.Extent.StartOffset] += '& { $KepikTarget = $script:KepikTargets[' + $index + ']; ' + $resolve
                    }
                    $close = ' }'
                    if ($first.Redirections | Where-Object {
                        $_ -is [System.Management.Automation.Language.MergingRedirectionAst] -and
                        $_.FromStream -in 'Error','All'
                    }) { $close = ' | & $script:KepikStream }' }
                    $edits[$first.Extent.EndOffset] = $close
                    $failed = '(!$? -or ' + $native + ')'
                }
            }
            # A table can keep its first set of columns for the whole script,
            # hiding a later projection. Finish common top-level object views
            # before the next statement. Leave captures, nested pipelines,
            # redirects and native byte streams to their original consumers.
            if ($next -and $block.Parent -eq $ast -and
                $step -is [System.Management.Automation.Language.PipelineAst] -and !$step.Background) {
                $tail = $step.PipelineElements[-1]
                if ($tail -is [System.Management.Automation.Language.CommandExpressionAst]) {
                    # Piping a standalone ++ or -- would print a normally silent value.
                    $view = $tail.Expression -isnot [System.Management.Automation.Language.UnaryExpressionAst]
                } else {
                    $view = $tail.GetCommandName() -match '^(Microsoft\.PowerShell\.\w+\\)?(Get-\w+|Select-Object|Select-String|Format-\w+|Write-Output|echo|write|select|pwd|gl|ls|dir|gci)$'
                }
                if ($view -and !$tail.Redirections.Count -and !$tail.Extent.Text.Contains('--%')) {
                    $edits[$step.Extent.EndOffset] += ' | Microsoft.PowerShell.Core\Out-Default'
                }
            }
            if ($guard) {
                $end = $step.Extent.EndOffset
                $edits[$end] += ';if (' + $failed + ' -and $LASTEXITCODE) { [Console]::Error.WriteLine("Stopped after native failure on line ' + $step.Extent.StartLineNumber + ' (exit $LASTEXITCODE).' + $hint + '"); exit $LASTEXITCODE }'
            }
        }
    }
    if (!$edits.Count) { return $ast.GetScriptBlock() }
    $text = [System.Text.StringBuilder]::new($source)
    for ($i = $edits.Count - 1; $i -ge 0; $i--) {
        [void]$text.Insert($edits.Keys[$i], $edits.Values[$i])
    }
    [scriptblock]::Create($text.ToString())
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
    [Console]::Error.WriteLine("[PowerShell runtime, $location, $($_.CategoryInfo.Category), $code] $detail")
    exit 1
}
if ($null -ne $LASTEXITCODE) { exit $LASTEXITCODE }
